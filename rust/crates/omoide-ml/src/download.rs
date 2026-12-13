//! Model downloads (blocking; call from a worker thread, never from inside a
//! tokio runtime thread).

use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Read, Write};
use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

use crate::MlError;

const ATTEMPTS: usize = 3;

/// Shared client with an inactivity timeout for multi-GB transfers.
pub fn http_client() -> &'static reqwest::blocking::Client {
    static CLIENT: OnceLock<reqwest::blocking::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        http_client_with_socket_timeout(Duration::from_secs(30)).expect("HTTP client")
    })
}

/// Bound connection setup and individual streaming reads. The blocking
/// client applies its timeout per `Read::read`, so progress can continue
/// throughout a large transfer.
pub fn http_client_with_socket_timeout(
    timeout: Duration,
) -> Result<reqwest::blocking::Client, MlError> {
    reqwest::blocking::Client::builder()
        .user_agent(concat!("omoide/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(timeout)
        .timeout(timeout)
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
    retry(|| {
        response(http_client(), url)?
            .json()
            .map_err(|e| (http_err(url, &e), true))
    })
}

type Attempt<T> = Result<T, (MlError, bool)>;

fn response(client: &reqwest::blocking::Client, url: &str) -> Attempt<reqwest::blocking::Response> {
    client
        .get(url)
        .send()
        .and_then(reqwest::blocking::Response::error_for_status)
        .map_err(|e| {
            let transient = e.status().is_none_or(|status| {
                status.is_server_error() || matches!(status.as_u16(), 408 | 429)
            });
            (http_err(url, e), transient)
        })
}

fn retry<T>(mut operation: impl FnMut() -> Attempt<T>) -> Result<T, MlError> {
    for attempt in 1..ATTEMPTS {
        match operation() {
            Ok(result) => return Ok(result),
            Err((error, false)) => return Err(error),
            Err((error, true)) => {
                tracing::warn!(attempt, %error, "Retrying model download");
                std::thread::sleep(Duration::from_millis(250 * attempt as u64));
            }
        }
    }
    operation().map_err(|(error, _)| error)
}

pub(crate) fn file_error(path: &Path) -> impl Fn(std::io::Error) -> MlError + '_ {
    |source| MlError::Io {
        path: path.to_path_buf(),
        source,
    }
}

pub(crate) fn file_size(path: &Path) -> Option<u64> {
    let metadata = path.metadata().ok()?;
    (metadata.is_file() && metadata.len() > 0).then_some(metadata.len())
}

/// Keep the returned file open while repairing the cache. A process exit
/// releases the OS lock, and all processes continue using the same lock file.
pub(crate) fn lock_cache(path: &Path) -> Result<File, MlError> {
    let io = file_error(path);
    std::fs::create_dir_all(path.parent().unwrap_or(Path::new("."))).map_err(&io)?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(&io)?;
    file.lock().map_err(io)?;
    Ok(file)
}

pub fn download_file(url: &str, dest: &Path) -> Result<(), MlError> {
    download_checked(http_client(), url, dest, |_| true)
}

pub(crate) fn download_checked(
    client: &reqwest::blocking::Client,
    url: &str,
    dest: &Path,
    valid: impl Fn(&Path) -> bool,
) -> Result<(), MlError> {
    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let io = file_error(dest);
    std::fs::create_dir_all(parent).map_err(&io)?;
    let io = |error| (io(error), false);
    retry(|| {
        let mut response = response(client, url)?;
        let mut temporary = tempfile::NamedTempFile::new_in(parent).map_err(io)?;
        {
            let mut out = BufWriter::with_capacity(1 << 20, temporary.as_file_mut());
            let mut buffer = vec![0; 64 * 1024];
            loop {
                let n = response
                    .read(&mut buffer)
                    .map_err(|e| (http_err(url, e), true))?;
                if n == 0 {
                    break;
                }
                out.write_all(&buffer[..n]).map_err(io)?;
            }
            out.flush().map_err(io)?;
        }
        if !valid(temporary.path()) || file_size(temporary.path()).is_none() {
            return Err((http_err(url, "invalid model file"), true));
        }
        temporary.persist(dest).map_err(|e| io(e.error))?;
        Ok(())
    })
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::{TcpListener, TcpStream};

    fn request(listener: &TcpListener) -> TcpStream {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let socket = loop {
            match listener.accept() {
                Ok((socket, _)) => break socket,
                Err(error)
                    if error.kind() == std::io::ErrorKind::WouldBlock
                        && std::time::Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(10))
                }
                Err(error) => panic!("waiting for HTTP request: {error}"),
            }
        };
        socket.set_nonblocking(false).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut reader = BufReader::new(&socket);
        let mut line = String::new();
        while reader.read_line(&mut line).unwrap() > 0 && line != "\r\n" {
            line.clear();
        }
        socket
    }

    #[test]
    fn interrupted_transfer_preserves_destination_and_retries() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}/model", listener.local_addr().unwrap());
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("model.onnx");
        std::fs::write(&file, b"old").unwrap();
        std::thread::scope(|scope| {
            let existing = &file;
            scope.spawn(move || {
                request(&listener)
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\n\r\nshort")
                    .unwrap();
                let mut stalled = request(&listener);
                stalled
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\n\r\nx")
                    .unwrap();
                assert_eq!(std::fs::read(existing).unwrap(), b"old");
                request(&listener)
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\n\r\ncomplete")
                    .unwrap();
            });
            let client = http_client_with_socket_timeout(Duration::from_millis(200)).unwrap();
            download_checked(&client, &url, &file, |_| true).unwrap();
        });
        assert_eq!(std::fs::read(&file).unwrap(), b"complete");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
