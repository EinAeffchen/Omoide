//! `omoide-server [--host HOST] [--port PORT] [--contract] [--default-profile]`: the API and web
//! server. Defaults to `127.0.0.1:8123` (`main.py::run_server`); Docker
//! passes `--host 0.0.0.0` (uvicorn's command line there). `--contract` is
//! for rust/tools/contract: task launches follow the
//! `X-Omoide-Contract-Tasks` header. `--default-profile` makes the default
//! profile the saved selection, e.g. when the selected one is unavailable.

use std::net::SocketAddr;

use omoide_config::logging::{configure_file_logging, init_logging};
use omoide_config::profiles::switch_to_default_profile;
use omoide_config::{ConfigError, RuntimeEnv};
use omoide_server::{router, startup};

struct Args {
    addr: SocketAddr,
    contract: bool,
    default_profile: bool,
}

fn parse_args() -> Result<Args, String> {
    let (mut host, mut port, mut contract) = ("127.0.0.1".to_string(), 8123u16, false);
    let mut default_profile = false;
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
            "--default-profile" => default_profile = true,
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    let addr = format!("{host}:{port}")
        .parse()
        .map_err(|e| format!("invalid address {host}:{port}: {e}"))?;
    Ok(Args {
        addr,
        contract,
        default_profile,
    })
}

fn main() {
    let Args {
        addr,
        contract,
        default_profile,
    } = match parse_args() {
        Ok(args) => args,
        Err(e) => {
            eprintln!(
                "{e}\nusage: omoide-server [--host HOST] [--port PORT] [--contract] [--default-profile]"
            );
            std::process::exit(2);
        }
    };
    init_logging();
    let env = RuntimeEnv::from_process(false);
    if default_profile {
        if env.is_docker {
            tracing::error!("--default-profile is only available outside Docker.");
            std::process::exit(2);
        }
        match switch_to_default_profile(&env) {
            Ok(path) => tracing::info!("Switched to the default profile at {}", path.display()),
            Err(e) => {
                tracing::error!("Could not switch to the default profile: {e}");
                std::process::exit(1);
            }
        }
    }
    let settings = match omoide_config::load_settings(&env) {
        Ok(settings) => settings,
        Err(e) => {
            let hint = match e {
                ConfigError::ProfileUnavailable { .. } => {
                    ". Reconnect the drive and restart, or restart with --default-profile to switch to the default profile"
                }
                _ => "",
            };
            tracing::error!("Could not load the settings: {e}{hint}.");
            std::process::exit(1);
        }
    };
    configure_file_logging(&settings.general.data_dir.join("logs"));

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    let result = rt.block_on(async move {
        let state = startup::startup_with_contract(env, settings, contract).await?;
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
    drop(rt);
    if let Err(e) = result {
        tracing::error!("{e}");
        std::process::exit(1);
    }
}
