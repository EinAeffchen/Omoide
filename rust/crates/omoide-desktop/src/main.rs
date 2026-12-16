//! Native window around the shared WASM app and an in-process loopback server.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod boot;
mod instance;
mod server;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use omoide_config::RuntimeEnv;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::platform::run_return::EventLoopExtRunReturn;
use tao::window::{Icon, WindowBuilder};
use wry::{WebContext, WebViewBuilder};

use boot::{BootLog, LOADING_HTML};

enum DesktopEvent {
    Ready {
        address: String,
    },
    ProfileUnavailable {
        error: String,
        reply: tokio::sync::oneshot::Sender<ProfileRecovery>,
    },
    Failed(String),
    Focus,
    PickDirectory(tokio::sync::oneshot::Sender<Result<String, String>>),
    SmokeReady,
    SmokeTimeout,
}

enum ProfileRecovery {
    Retry,
    Default,
    Exit,
}

struct Options {
    env: RuntimeEnv,
    smoke_test: Option<PathBuf>,
}

fn environment() -> Result<Option<Options>, String> {
    let mut env = RuntimeEnv::from_process(true);
    if let Some(bundle) = std::env::current_exe()
        .ok()
        .as_deref()
        .and_then(boot::sibling_bundle)
    {
        env.default_static_dir = bundle;
    }
    if !env.default_static_dir.join("index.html").is_file() {
        use cargo_packager_resource_resolver::{PackageFormat, resources_dir};
        #[cfg(windows)]
        let format = PackageFormat::Nsis;
        #[cfg(target_os = "macos")]
        let format = PackageFormat::App;
        #[cfg(target_os = "linux")]
        let format = if std::env::var_os("APPDIR").is_some() {
            PackageFormat::AppImage
        } else {
            PackageFormat::Deb
        };
        if let Ok(resources) = resources_dir(format) {
            env.default_static_dir = resources.join("dist");
        }
    }
    let mut args = std::env::args().skip(1);
    let mut smoke_test = None;
    let mut explicit_config = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--config-dir" => {
                explicit_config = true;
                env.config_dir = PathBuf::from(args.next().ok_or("--config-dir needs a path")?)
            }
            "--static-dir" => {
                env.default_static_dir =
                    PathBuf::from(args.next().ok_or("--static-dir needs a path")?)
            }
            "--help" | "-h" => {
                println!(
                    "omoide-desktop [--config-dir PATH] [--static-dir PATH] [--smoke-test REPORT.json]"
                );
                return Ok(None);
            }
            "--smoke-test" => {
                smoke_test = Some(PathBuf::from(
                    args.next().ok_or("--smoke-test needs a report path")?,
                ));
            }
            _ => return Err(format!("Unknown argument: {arg}")),
        }
    }
    if env.is_docker {
        return Err("Use omoide-server inside Docker.".into());
    }
    if smoke_test.is_some() && !explicit_config {
        return Err("--smoke-test requires an explicit disposable --config-dir".into());
    }
    Ok(Some(Options { env, smoke_test }))
}

fn open_external(value: &str) {
    if let Ok(url) = url::Url::parse(value)
        && matches!(url.scheme(), "http" | "https")
        && let Err(e) = opener::open(url.as_str())
    {
        tracing::warn!("Could not open link: {e}");
    }
}

fn same_app_url(value: &str, origin: &Mutex<Option<url::Url>>) -> bool {
    value == "about:blank"
        || url::Url::parse(value).is_ok_and(|url| {
            origin
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|base| url.origin() == base.origin())
        })
}

fn run(env: RuntimeEnv, boot: BootLog, smoke_test: bool) -> Result<(), Box<dyn std::error::Error>> {
    let Some(instance) = instance::Instance::acquire(&env.config_dir)? else {
        if smoke_test {
            return Err("Smoke profile is already in use".into());
        }
        boot.write("launcher: focused existing instance");
        return Ok(());
    };
    omoide_config::logging::init_logging();
    let panic_log = boot.clone();
    let previous_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        panic_log.write(format!("PANIC: {info}"));
        previous_hook(info);
    }));
    let mut events = EventLoopBuilder::<DesktopEvent>::with_user_event().build();
    let window = WindowBuilder::new()
        .with_title("Omoide")
        .with_inner_size(tao::dpi::LogicalSize::new(1280.0, 720.0))
        .with_window_icon(Some(window_icon()?))
        .build(&events)?;
    let storage = env.config_dir.join("webview");
    std::fs::create_dir_all(&storage)?;
    let mut context = WebContext::new(Some(storage));
    let origin = Arc::new(Mutex::new(None));
    let navigation_origin = origin.clone();
    let smoke_proxy = events.create_proxy();
    let builder = WebViewBuilder::new_with_web_context(&mut context)
        .with_html(LOADING_HTML)
        .with_initialization_script("window.__OMOIDE_DESKTOP__ = true;")
        .with_initialization_script(if smoke_test { SMOKE_SCRIPT } else { "" })
        .with_ipc_handler(move |request| {
            if smoke_test && request.body() == "omoide-smoke-ready" {
                let _ = smoke_proxy.send_event(DesktopEvent::SmokeReady);
            }
        })
        .with_navigation_handler(move |url| {
            if same_app_url(&url, &navigation_origin) {
                return true;
            }
            open_external(&url);
            false
        })
        .with_new_window_req_handler(|url, _| {
            open_external(&url);
            wry::NewWindowResponse::Deny
        });
    #[cfg(windows)]
    let builder = {
        use wry::WebViewBuilderExtWindows;
        if omoide_config::env_flag("OMOIDE_WEBVIEW_DISABLE_GPU") {
            builder.with_additional_browser_args("--disable-gpu")
        } else {
            builder
        }
    };
    #[cfg(any(windows, target_os = "macos"))]
    let webview = builder.build(&window)?;
    #[cfg(target_os = "linux")]
    let webview = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        builder.build_gtk(window.default_vbox().ok_or("Missing GTK container")?)?
    };
    boot.write("launcher: loading window created");
    if smoke_test {
        let timeout = events.create_proxy();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(60));
            let _ = timeout.send_event(DesktopEvent::SmokeTimeout);
        });
    }

    let focus = events.create_proxy();
    let listener = instance.listener.try_clone()?;
    listener.set_nonblocking(false)?;
    std::thread::Builder::new()
        .name("desktop-activation".into())
        .spawn(move || {
            for stream in listener.incoming() {
                if stream.is_err() || focus.send_event(DesktopEvent::Focus).is_err() {
                    break;
                }
            }
        })?;
    let (stop, stopped, server) =
        server::start(env, events.create_proxy(), boot.clone(), smoke_test)?;
    let mut stop = Some(stop);
    let mut smoke_result = if smoke_test {
        Err("The WebView did not render the application".to_owned())
    } else {
        Ok(())
    };
    events.run_return(|event, _, flow| {
        *flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(DesktopEvent::Ready { address }) => {
                *origin.lock().unwrap() = url::Url::parse(&address).ok();
                boot.write(format!("boot: serving {address}"));
                if let Err(e) = webview.load_url(&address) {
                    boot.write(format!("boot: navigation failed: {e}"));
                    let _ = webview.load_html(&boot.error_html(&e.to_string()));
                }
            }
            Event::UserEvent(DesktopEvent::ProfileUnavailable { error, reply }) => {
                let choice = rfd::MessageDialog::new()
                    .set_parent(&window)
                    .set_title("Omoide – Profile Unavailable")
                    .set_description(format!(
                        "{error}\n\nReconnect the drive and choose Yes to retry. Choose No to switch to the default profile. The unavailable profile stays listed under Configuration → Profiles, where you can switch back once it is available or relink it. Choose Cancel to close Omoide."
                    ))
                    .set_level(rfd::MessageLevel::Warning)
                    .set_buttons(rfd::MessageButtons::YesNoCancel)
                    .show();
                let recovery = match choice {
                    rfd::MessageDialogResult::Yes => ProfileRecovery::Retry,
                    rfd::MessageDialogResult::No => ProfileRecovery::Default,
                    _ => {
                        *flow = ControlFlow::Exit;
                        ProfileRecovery::Exit
                    }
                };
                let _ = reply.send(recovery);
            }
            Event::UserEvent(DesktopEvent::Failed(error)) => {
                boot.write(format!("boot: FAILED: {error}"));
                if let Err(e) = webview.load_html(&boot.error_html(&error)) {
                    boot.write(format!("boot: could not display the error page: {e}"));
                }
                // Exit the broken window and let main show a native error.
                // NavigateToString error pages alone can leave a blank view.
                smoke_result = Err(error);
                *flow = ControlFlow::Exit;
            }
            Event::UserEvent(DesktopEvent::SmokeReady) => {
                boot.write("smoke: actual WASM application rendered and API replied");
                smoke_result = Ok(());
                *flow = ControlFlow::Exit;
            }
            Event::UserEvent(DesktopEvent::SmokeTimeout) => {
                boot.write("smoke: WebView startup timed out");
                *flow = ControlFlow::Exit;
            }
            Event::UserEvent(DesktopEvent::Focus) => {
                window.set_minimized(false);
                window.set_focus();
                boot.write("launcher: activation received");
            }
            Event::UserEvent(DesktopEvent::PickDirectory(reply)) => {
                if !reply.is_closed() {
                    let selected = rfd::FileDialog::new()
                        .set_parent(&window)
                        .set_title("Select folder")
                        .pick_folder();
                    let _ = reply.send(Ok(selected
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_default()));
                }
            }
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                boot.write("launcher: window closed; stopping server");
                if let Some(stop) = stop.take() {
                    let _ = stop.send(());
                }
                *flow = ControlFlow::Exit;
            }
            _ => {}
        }
    });
    if let Some(stop) = stop.take() {
        let _ = stop.send(());
    }
    drop(webview);
    drop(context);
    if stopped.recv_timeout(Duration::from_secs(10)).is_ok() {
        let _ = server.join();
    } else {
        boot.write("shutdown: exceeded 10 second deadline");
    }
    boot.write("launcher: stopped");
    smoke_result.map_err(|error| -> Box<dyn std::error::Error> { error.into() })?;
    Ok(())
}

fn window_icon() -> Result<Icon, Box<dyn std::error::Error>> {
    let image =
        image::load_from_memory(include_bytes!("../../../assets/brand/app-icon.png"))?.into_rgba8();
    let (width, height) = image.dimensions();
    Ok(Icon::from_rgba(image.into_raw(), width, height)?)
}

fn main() {
    let Options { env, smoke_test } = match environment() {
        Ok(Some(options)) => options,
        Ok(None) => return,
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(2);
        }
    };
    let boot = BootLog::new(&env.config_dir);
    boot.write("launcher: starting Rust desktop");
    let result = run(env, boot.clone(), smoke_test.is_some());
    if let Some(report) = smoke_test {
        let document = match &result {
            Ok(()) => serde_json::json!({
                "status":"passed",
                "webview_rendered":true,
                "runtime_gpu_providers":omoide_ml::session::runtime_gpu_providers(),
                "providers":omoide_ml::session::resolve_providers(true).0,
            }),
            Err(error) => serde_json::json!({"status":"failed", "error":error.to_string()}),
        };
        if let Err(error) = std::fs::write(report, document.to_string()) {
            boot.write(format!("Could not write smoke report: {error}"));
            std::process::exit(1);
        }
        if result.is_err() {
            std::process::exit(1);
        }
        return;
    }
    if let Err(error) = result {
        boot.write(format!("launcher: FAILED: {error}"));
        rfd::MessageDialog::new()
            .set_title("Omoide – Startup Error")
            .set_description(format!("{error}\n\nDetails: {}", boot.0.display()))
            .set_level(rfd::MessageLevel::Error)
            .show();
        std::process::exit(1);
    }
}

// Only enabled by the explicit CI diagnostic flag. This checks the actual
// shared WASM app, rather than treating a listening socket as a working UI.
const SMOKE_SCRIPT: &str = r#"
if (location.hostname === '127.0.0.1') {
    const timer = setInterval(async () => {
        if (!document.querySelector('#main-content h1') || !window.runtimeConfig) return;
        clearInterval(timer);
        try {
            const response = await fetch('/api/config/');
            const settings = await response.json();
            if (response.ok && settings.general.is_binary) window.ipc.postMessage('omoide-smoke-ready');
        } catch (_) { /* Rust's watchdog reports the failure. */ }
    }, 100);
}
"#;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn navigation_stays_on_the_actual_server_origin() {
        let origin = Mutex::new(Some(url::Url::parse("http://127.0.0.1:12345").unwrap()));
        assert!(same_app_url("http://127.0.0.1:12345/images", &origin));
        for url in [
            "http://127.0.0.1:12346/",
            "https://example.com",
            "file:///C:/secret",
            "javascript:alert(1)",
        ] {
            assert!(!same_app_url(url, &origin));
        }
    }
}
