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
    Ready(String),
    Failed(String),
    Focus,
    PickDirectory(tokio::sync::oneshot::Sender<Result<String, String>>),
}

fn environment() -> Result<Option<RuntimeEnv>, String> {
    let mut env = RuntimeEnv::from_process(true);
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
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--config-dir" => {
                env.config_dir = PathBuf::from(args.next().ok_or("--config-dir needs a path")?)
            }
            "--static-dir" => {
                env.default_static_dir =
                    PathBuf::from(args.next().ok_or("--static-dir needs a path")?)
            }
            "--help" | "-h" => {
                println!("omoide-desktop [--config-dir PATH] [--static-dir PATH]");
                return Ok(None);
            }
            _ => return Err(format!("Unknown argument: {arg}")),
        }
    }
    if env.is_docker {
        return Err("Use omoide-server inside Docker.".into());
    }
    Ok(Some(env))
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

fn run(env: RuntimeEnv, boot: BootLog) -> Result<(), Box<dyn std::error::Error>> {
    let Some(instance) = instance::Instance::acquire(&env.config_dir)? else {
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
    let builder = WebViewBuilder::new_with_web_context(&mut context)
        .with_html(LOADING_HTML)
        .with_initialization_script("window.__OMOIDE_DESKTOP__ = true;")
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
    let (stop, stopped, server) = server::start(env, events.create_proxy(), boot.clone())?;
    let mut stop = Some(stop);
    events.run_return(|event, _, flow| {
        *flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(DesktopEvent::Ready(address)) => {
                *origin.lock().unwrap() = url::Url::parse(&address).ok();
                boot.write(format!("boot: serving {address}"));
                if let Err(e) = webview.load_url(&address) {
                    boot.write(format!("boot: navigation failed: {e}"));
                    let _ = webview.load_html(&boot.error_html(&e.to_string()));
                }
            }
            Event::UserEvent(DesktopEvent::Failed(error)) => {
                boot.write(format!("boot: FAILED: {error}"));
                let _ = webview.load_html(&boot.error_html(&error));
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
    drop(stop);
    drop(webview);
    drop(context);
    if stopped.recv_timeout(Duration::from_secs(10)).is_ok() {
        let _ = server.join();
    } else {
        boot.write("shutdown: exceeded 10 second deadline");
    }
    boot.write("launcher: stopped");
    Ok(())
}

fn window_icon() -> Result<Icon, Box<dyn std::error::Error>> {
    let image = image::load_from_memory(include_bytes!(
        "../../../../frontend/public/brand/app-icon.png"
    ))?
    .into_rgba8();
    let (width, height) = image.dimensions();
    Ok(Icon::from_rgba(image.into_raw(), width, height)?)
}

fn main() {
    let env = match environment() {
        Ok(Some(env)) => env,
        Ok(None) => return,
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(2);
        }
    };
    let boot = BootLog::new(&env.config_dir);
    boot.write("launcher: starting Rust desktop");
    if let Err(error) = run(env, boot.clone()) {
        boot.write(format!("launcher: FAILED: {error}"));
        rfd::MessageDialog::new()
            .set_title("Omoide – Startup Error")
            .set_description(format!("{error}\n\nDetails: {}", boot.0.display()))
            .set_level(rfd::MessageLevel::Error)
            .show();
        std::process::exit(1);
    }
}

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
