use crate::{DesktopEvent, ProfileRecovery, boot::BootLog};
use omoide_config::profiles::switch_to_default_profile;
use omoide_config::{AppSettings, ConfigError, RuntimeEnv};
use std::sync::{Arc, mpsc};
use std::time::Duration;
use tao::event_loop::EventLoopProxy;

type ServerThread = (
    tokio::sync::oneshot::Sender<()>,
    mpsc::Receiver<()>,
    std::thread::JoinHandle<()>,
);

pub fn start(
    env: RuntimeEnv,
    proxy: EventLoopProxy<DesktopEvent>,
    boot: BootLog,
    smoke_test: bool,
) -> std::io::Result<ServerThread> {
    let (stop, mut stopping) = tokio::sync::oneshot::channel();
    let (done, stopped) = mpsc::channel();
    let thread = std::thread::Builder::new()
        .name("omoide-server".into())
        .spawn(move || {
            let result = (|| -> Result<(), String> {
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .build()
                    .map_err(|e| e.to_string())?;
                let result = rt.block_on(async {
                    let Some(settings) =
                        load_settings(&env, &proxy, &boot, smoke_test, &mut stopping).await?
                    else {
                        return Ok(());
                    };
                    crate::boot::validate_bundle(&settings.general.static_dir)?;
                    #[cfg(feature = "load-dynamic")]
                    {
                        let library = std::env::var_os("ORT_DYLIB_PATH")
                            .map(std::path::PathBuf::from)
                            .unwrap_or_else(|| {
                                let name = format!(
                                    "{}onnxruntime{}",
                                    std::env::consts::DLL_PREFIX,
                                    std::env::consts::DLL_SUFFIX
                                );
                                std::env::current_exe()
                                    .ok()
                                    .and_then(|exe| exe.parent().map(|dir| dir.join(&name)))
                                    .filter(|path| path.is_file())
                                    .unwrap_or_else(|| {
                                        let resources =
                                            settings.general.static_dir.parent().unwrap();
                                        let framework = resources.join("../Frameworks").join(&name);
                                        if framework.is_file() {
                                            framework
                                        } else {
                                            resources.join(name)
                                        }
                                    })
                            });
                        // Select the bundled DLL before any ML API can initialize ORT.
                        // The session factory creates and owns its named Environment.
                        let _builder = ort::init_from(library)
                            .map_err(|e| format!("Could not load ONNX Runtime: {e}"))?;
                    }
                    omoide_config::logging::configure_file_logging(
                        &settings.general.data_dir.join("logs"),
                    );
                    // Reuse the last free port to preserve browser preferences across restarts.
                    let port_file = env.config_dir.join("desktop-port");
                    let port = std::fs::read_to_string(&port_file)
                        .ok()
                        .and_then(|s| s.trim().parse::<u16>().ok())
                        .unwrap_or(0);
                    let listener = match tokio::net::TcpListener::bind(("127.0.0.1", port)).await {
                        Ok(listener) => listener,
                        Err(_) => tokio::net::TcpListener::bind(("127.0.0.1", 0))
                            .await
                            .map_err(|e| e.to_string())?,
                    };
                    let addr = listener.local_addr().map_err(|e| e.to_string())?;
                    std::fs::write(port_file, addr.port().to_string())
                        .map_err(|e| e.to_string())?;
                    let state = omoide_server::startup::startup(env, settings).await?;
                    let picker_proxy = proxy.clone();
                    let _ = state.directory_picker.set(Arc::new(move || {
                        let (reply, receive) = tokio::sync::oneshot::channel();
                        let _ = picker_proxy.send_event(DesktopEvent::PickDirectory(reply));
                        receive
                    }));
                    let _ = proxy.send_event(DesktopEvent::Ready {
                        address: format!("http://{addr}"),
                    });
                    let result = axum::serve(
                        listener,
                        omoide_server::router(state.clone())
                            .into_make_service_with_connect_info::<std::net::SocketAddr>(),
                    )
                    .with_graceful_shutdown(async {
                        let _ = stopping.await;
                    })
                    .await
                    .map_err(|e| e.to_string());
                    omoide_server::startup::shutdown(state).await;
                    boot.write("shutdown: tasks cleaned up");
                    result
                });
                rt.shutdown_timeout(Duration::from_secs(2));
                result
            })();
            if let Err(error) = result {
                boot.write(format!("boot: FAILED: {error}"));
                let _ = proxy.send_event(DesktopEvent::Failed(error));
            }
            let _ = done.send(());
        })?;
    Ok((stop, stopped, thread))
}

/// Load the selected profile's settings. While the profile is unavailable, ask
/// whether to retry or switch to the default profile; `None` means exit.
async fn load_settings(
    env: &RuntimeEnv,
    proxy: &EventLoopProxy<DesktopEvent>,
    boot: &BootLog,
    smoke_test: bool,
    stopping: &mut tokio::sync::oneshot::Receiver<()>,
) -> Result<Option<AppSettings>, String> {
    loop {
        boot.write("boot: loading settings");
        let error = match omoide_config::load_settings(env) {
            Ok(settings) => return Ok(Some(settings)),
            Err(error @ ConfigError::ProfileUnavailable { .. }) if !smoke_test => error.to_string(),
            Err(error) => return Err(error.to_string()),
        };
        boot.write(&error);
        let (reply, choice) = tokio::sync::oneshot::channel();
        let event = DesktopEvent::ProfileUnavailable { error, reply };
        if proxy.send_event(event).is_err() {
            return Ok(None);
        }
        let recovery = tokio::select! {
            choice = choice => choice.unwrap_or(ProfileRecovery::Exit),
            _ = &mut *stopping => return Ok(None),
        };
        match recovery {
            ProfileRecovery::Retry => {}
            ProfileRecovery::Default => {
                switch_to_default_profile(env).map_err(|e| e.to_string())?;
                boot.write("boot: switched to the default profile");
            }
            ProfileRecovery::Exit => return Ok(None),
        }
    }
}
