//! Model downloads (blocking; call from a worker thread, never from inside a
//! tokio runtime thread).
//!
//! Python uses `urllib.request.urlopen` without a timeout and writes
//! `<dest>.part` before renaming; so does this module.

use std::io::Write;
use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

use crate::MlError;

/// Shared HTTP client: no overall timeout (multi-GB model files), a connect
/// timeout so a dead network fails instead of hanging forever.
pub fn http_client() -> &'static reqwest::blocking::Client {
    static CLIENT: OnceLock<reqwest::blocking::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::blocking::Client::builder()
            .user_agent(concat!("omoide/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(30))
            .timeout(None)
            .build()
            .expect("HTTP client")
    })
}

/// A client like `urlopen(url, timeout=…)`: `timeout` bounds the connect and
/// every single read (it restarts with each chunk), not the whole transfer.
pub fn http_client_with_socket_timeout(
    timeout: Duration,
) -> Result<reqwest::blocking::Client, MlError> {
    reqwest::blocking::ClientBuilder::from(
        reqwest::Client::builder()
            .connect_timeout(timeout)
            .read_timeout(timeout),
    )
    .user_agent(concat!("omoide/", env!("CARGO_PKG_VERSION")))
    .timeout(None)
    .build()
    .map_err(|e| MlError::Model(format!("HTTP client: {e}")))
}

pub(crate) fn http_err(url: &str, err: impl std::fmt::Display) -> MlError {
    MlError::Download {
        url: url.to_owned(),
        message: err.to_string(),
    }
}

/// `GET url` as JSON.
pub fn get_json(url: &str) -> Result<serde_json::Value, MlError> {
    http_client()
        .get(url)
        .send()
        .and_then(reqwest::blocking::Response::error_for_status)
        .and_then(reqwest::blocking::Response::json)
        .map_err(|e| http_err(url, e))
}

/// `_download_file(url, dest)`: streams into `<dest>.part`, then renames.
pub fn download_file(url: &str, dest: &Path) -> Result<(), MlError> {
    let io = |source| MlError::Io {
        path: dest.to_path_buf(),
        source,
    };
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(io)?;
    }
    let mut tmp_name = dest.as_os_str().to_owned();
    tmp_name.push(".part");
    let tmp = std::path::PathBuf::from(tmp_name);
    let mut response = http_client()
        .get(url)
        .send()
        .and_then(reqwest::blocking::Response::error_for_status)
        .map_err(|e| http_err(url, e))?;
    let mut out =
        std::io::BufWriter::with_capacity(1 << 20, std::fs::File::create(&tmp).map_err(io)?);
    response.copy_to(&mut out).map_err(|e| http_err(url, e))?;
    out.flush().map_err(io)?;
    drop(out);
    std::fs::rename(&tmp, dest).map_err(io)
}

/// Runs `jobs` on up to `workers` threads (`ThreadPoolExecutor.map`): every
/// job runs, the first error in job order is returned.
pub fn run_parallel<T: Sync>(
    jobs: &[T],
    workers: usize,
    job: impl Fn(&T) -> Result<(), MlError> + Sync,
) -> Result<(), MlError> {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let results: Vec<std::sync::Mutex<Option<Result<(), MlError>>>> =
        jobs.iter().map(|_| std::sync::Mutex::new(None)).collect();
    std::thread::scope(|scope| {
        for _ in 0..workers.min(jobs.len()) {
            scope.spawn(|| {
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(item) = jobs.get(i) else { break };
                    let result = job(item);
                    *results[i].lock().unwrap_or_else(|e| e.into_inner()) = Some(result);
                }
            });
        }
    });
    for slot in results {
        if let Some(Err(err)) = slot.into_inner().unwrap_or_else(|e| e.into_inner()) {
            return Err(err);
        }
    }
    Ok(())
}
