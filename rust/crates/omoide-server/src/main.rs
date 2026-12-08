//! `omoide-server [--host HOST] [--port PORT]`: the API and web server.
//! Defaults to `127.0.0.1:8123` (`main.py::run_server`); Docker passes
//! `--host 0.0.0.0` (uvicorn's command line there).

use std::net::SocketAddr;

use omoide_config::RuntimeEnv;
use omoide_config::logging::{configure_file_logging, init_logging};
use omoide_server::{router, startup};

fn parse_args() -> Result<SocketAddr, String> {
    let (mut host, mut port) = ("127.0.0.1".to_string(), 8123u16);
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--host" => host = args.next().ok_or("--host needs a value")?,
            "--port" => {
                port = args
                    .next()
                    .ok_or("--port needs a value")?
                    .parse()
                    .map_err(|e| format!("invalid --port: {e}"))?
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    format!("{host}:{port}")
        .parse()
        .map_err(|e| format!("invalid address {host}:{port}: {e}"))
}

fn main() {
    let addr = match parse_args() {
        Ok(addr) => addr,
        Err(e) => {
            eprintln!("{e}\nusage: omoide-server [--host HOST] [--port PORT]");
            std::process::exit(2);
        }
    };
    init_logging();
    let env = RuntimeEnv::from_process(false);
    let settings = match omoide_config::load_settings(&env) {
        Ok(s) => s,
        Err(e) => {
            tracing::error!("Could not load the settings: {e}");
            std::process::exit(1);
        }
    };
    configure_file_logging(&settings.general.data_dir.join("logs"));

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    let result = rt.block_on(async move {
        let state = startup::startup(env, settings).await?;
        let listener = tokio::net::TcpListener::bind(addr)
            .await
            .map_err(|e| format!("Could not bind {addr}: {e}"))?;
        tracing::info!("Serving on http://{addr}");
        axum::serve(listener, router(state.clone()))
            .with_graceful_shutdown(async {
                let _ = tokio::signal::ctrl_c().await;
            })
            .await
            .map_err(|e| e.to_string())?;
        startup::shutdown(state).await;
        Ok::<(), String>(())
    });
    if let Err(e) = result {
        tracing::error!("{e}");
        std::process::exit(1);
    }
}
