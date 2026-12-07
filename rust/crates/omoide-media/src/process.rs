//! Silent subprocesses with a timeout: `app/subprocess_helpers.py`
//! (`run_silent`: no console window on Windows) plus the `timeout=` of
//! `subprocess.run`, which kills the child when it expires.

use std::ffi::OsStr;
use std::io::Read;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// The output of a finished command, decoded like Python's
/// `text=True, encoding="utf-8", errors="replace"`.
#[derive(Debug, Clone)]
pub struct Output {
    pub status: ExitStatus,
    pub stdout: String,
    pub stderr: String,
}

impl Output {
    pub fn success(&self) -> bool {
        self.status.success()
    }

    /// The exit code; `-1` when killed by a signal.
    pub fn code(&self) -> i32 {
        self.status.code().unwrap_or(-1)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RunError {
    /// `subprocess.TimeoutExpired`: the child was killed.
    #[error("timeout after {}s", .0.as_secs())]
    Timeout(Duration),
    /// The program could not be started (missing binary, permissions).
    #[error("{0}")]
    Spawn(#[from] std::io::Error),
}

/// A [`Command`] that opens no console window on Windows
/// (`CREATE_NO_WINDOW`, `apply_no_window_flags`).
pub fn silent_command(program: impl AsRef<OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// `run_silent(cmd, capture_output=True, text=True, timeout=...)`: runs
/// `program args…` without stdin, captures both streams and kills the child
/// after `timeout`.
pub fn run_silent<I, S>(
    program: impl AsRef<OsStr>,
    args: I,
    timeout: Duration,
) -> Result<Output, RunError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let out = run_silent_bytes(program, args, timeout)?;
    Ok(Output {
        status: out.status,
        stdout: lossy(out.stdout),
        stderr: lossy(out.stderr),
    })
}

/// The undecoded output of a finished command (`text=False`).
#[derive(Debug, Clone)]
pub struct BytesOutput {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl BytesOutput {
    pub fn success(&self) -> bool {
        self.status.success()
    }

    /// The exit code; `-1` when killed by a signal.
    pub fn code(&self) -> i32 {
        self.status.code().unwrap_or(-1)
    }
}

/// [`run_silent`] with binary output (frames on stdout).
pub fn run_silent_bytes<I, S>(
    program: impl AsRef<OsStr>,
    args: I,
    timeout: Duration,
) -> Result<BytesOutput, RunError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut child = silent_command(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stdout = drain(child.stdout.take());
    let stderr = drain(child.stderr.take());
    let status = match wait_timeout(&mut child, timeout)? {
        Some(status) => status,
        None => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(RunError::Timeout(timeout));
        }
    };
    Ok(BytesOutput {
        status,
        stdout: stdout.join().unwrap_or_default(),
        stderr: stderr.join().unwrap_or_default(),
    })
}

/// Reads a pipe to the end on its own thread, so a chatty child can't block
/// on a full pipe while we wait for it.
pub(crate) fn drain<R: Read + Send + 'static>(pipe: Option<R>) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut buf);
        }
        buf
    })
}

pub(crate) fn wait_timeout(
    child: &mut Child,
    timeout: Duration,
) -> std::io::Result<Option<ExitStatus>> {
    let deadline = Instant::now() + timeout;
    let mut pause = Duration::from_millis(1);
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        let now = Instant::now();
        if now >= deadline {
            return Ok(None);
        }
        thread::sleep(pause.min(deadline - now));
        pause = (pause * 2).min(Duration::from_millis(50));
    }
}

pub(crate) fn lossy(bytes: Vec<u8>) -> String {
    match String::from_utf8(bytes) {
        Ok(s) => s,
        Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_program_is_a_spawn_error() {
        let err = run_silent("omoide-no-such-program", ["-x"], Duration::from_secs(1)).unwrap_err();
        assert!(matches!(err, RunError::Spawn(_)), "{err:?}");
    }
}
