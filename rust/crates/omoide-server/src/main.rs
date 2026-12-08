//! `omoide-server [--host HOST] [--port PORT] [--contract]`: the API and web
//! server. Defaults to `127.0.0.1:8123` (`main.py::run_server`); Docker
//! passes `--host 0.0.0.0` (uvicorn's command line there). `--contract` is
//! for rust/tools/contract: task launches follow the
//! `X-Omoide-Contract-Tasks` header.

use std::net::SocketAddr;

use omoide_config::RuntimeEnv;
use omoide_config::logging::{configure_file_logging, init_logging};
use omoide_server::{router, startup};

struct Args {
    addr: SocketAddr,
    contract: bool,
}

fn parse_args() -> Result<Args, String> {
    let (mut host, mut port, mut contract) = ("127.0.0.1".to_string(), 8123u16, false);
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
            "--contract" => contract = true,
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    let addr = format!("{host}:{port}")
        .parse()
        .map_err(|e| format!("invalid address {host}:{port}: {e}"))?;
    Ok(Args { addr, contract })
}

fn main() {
    let Args { addr, contract } = match parse_args() {
        Ok(args) => args,
        Err(e) => {
            eprintln!("{e}\nusage: omoide-server [--host HOST] [--port PORT] [--contract]");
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
        state.set_contract_mode(contract);
        let listener = tokio::net::TcpListener::bind(addr)
            .await
            .map_err(|e| format!("Could not bind {addr}: {e}"))?;
        tracing::info!("Serving on http://{addr}");
        axum::serve(
            listener,
            router(state.clone()).into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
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
