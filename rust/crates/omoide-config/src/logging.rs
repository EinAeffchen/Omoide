//! Logging like `app/logger.py` (PLAN.md task P1-6).
//!
//! - Format: `2026-12-06 12:16:21,435 app INFO [file.rs:165] message` (Python's
//!   `%(asctime)s %(name)s %(levelname)s [%(filename)s:%(lineno)d] %(message)s`;
//!   Omoide's own crates log as `app`, other crates under their target).
//! - Console: stdout. File: `<data_dir>/logs/omoide.log`, rotated at 5 MiB with
//!   5 backups (`omoide.log.1` … `.5`), exactly like `RotatingFileHandler`.
//! - [`configure_file_logging`] re-targets the file on a profile switch and is
//!   a no-op for the current path.
//! - Level: Omoide crates DEBUG, `tower_http` INFO (uvicorn's loggers), the rest
//!   WARN; `RUST_LOG` overrides.
//! - A panic hook logs panics before the default hook runs (Python has no
//!   equivalent; an uncaught exception there is logged by uvicorn as a 500).

use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::fmt::format::Writer;
use tracing_subscriber::fmt::{FmtContext, FormatEvent, FormatFields, MakeWriter};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::{EnvFilter, Layer};

pub const LOG_FILE_NAME: &str = "omoide.log";
pub const MAX_BYTES: u64 = 5 * 1024 * 1024;
pub const BACKUP_COUNT: u32 = 5;
const DEFAULT_FILTER: &str = "warn,omoide=debug,tower_http=info";

/// Python's record format.
pub struct PyFormat;

impl<S, N> FormatEvent<S, N> for PyFormat
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    N: for<'a> FormatFields<'a> + 'static,
{
    fn format_event(
        &self,
        ctx: &FmtContext<'_, S, N>,
        mut writer: Writer<'_>,
        event: &Event<'_>,
    ) -> fmt::Result {
        let meta = event.metadata();
        let target = meta.target();
        let name = if target.starts_with("omoide") {
            "app"
        } else {
            target.split("::").next().unwrap_or(target)
        };
        let level = match *meta.level() {
            Level::ERROR => "ERROR",
            Level::WARN => "WARNING",
            Level::INFO => "INFO",
            Level::DEBUG => "DEBUG",
            Level::TRACE => "TRACE",
        };
        let file = meta
            .file()
            .map(|f| f.rsplit(['/', '\\']).next().unwrap_or(f))
            .unwrap_or("?");
        write!(
            writer,
            "{} {name} {level} [{file}:{}] ",
            chrono::Local::now().format("%Y-%m-%d %H:%M:%S,%3f"),
            meta.line().unwrap_or(0)
        )?;
        ctx.field_format().format_fields(writer.by_ref(), event)?;
        writeln!(writer)
    }
}

/// `logging.handlers.RotatingFileHandler(maxBytes, backupCount)`.
pub struct RotatingFile {
    path: PathBuf,
    file: File,
    size: u64,
    max_bytes: u64,
    backup_count: u32,
}

impl RotatingFile {
    pub fn open(path: &Path, max_bytes: u64, backup_count: u32) -> io::Result<RotatingFile> {
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        let size = file.metadata()?.len();
        Ok(RotatingFile {
            path: path.to_path_buf(),
            file,
            size,
            max_bytes,
            backup_count,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn backup(&self, i: u32) -> PathBuf {
        let mut name = self.path.as_os_str().to_owned();
        name.push(format!(".{i}"));
        PathBuf::from(name)
    }

    /// `doRollover`: `.N-1 -> .N`, …, `.1 -> .2`, base -> `.1`, reopen.
    fn rollover(&mut self) -> io::Result<()> {
        if self.backup_count > 0 {
            for i in (1..self.backup_count).rev() {
                let (src, dst) = (self.backup(i), self.backup(i + 1));
                if src.exists() {
                    let _ = std::fs::remove_file(&dst);
                    std::fs::rename(&src, &dst)?;
                }
            }
            let first = self.backup(1);
            let _ = std::fs::remove_file(&first);
            std::fs::rename(&self.path, &first)?;
            self.file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)?;
        } else {
            self.file = File::create(&self.path)?;
        }
        self.size = 0;
        Ok(())
    }

    /// Writes one formatted record; rolls over first when it would reach
    /// `max_bytes` (`shouldRollover`: `tell() + len(msg) >= maxBytes`).
    pub fn write_record(&mut self, record: &[u8]) -> io::Result<()> {
        if self.max_bytes > 0 && self.size > 0 && self.size + record.len() as u64 >= self.max_bytes
        {
            self.rollover()?;
        }
        self.file.write_all(record)?;
        self.size += record.len() as u64;
        Ok(())
    }
}

/// The re-targetable file destination shared by the subscriber.
#[derive(Clone, Default)]
pub struct FileSink(Arc<Mutex<Option<RotatingFile>>>);

impl FileSink {
    /// Points the sink at `<log_dir>/omoide.log`. Returns the file path and
    /// whether it changed (callers log "File logging enabled at" then).
    pub fn set_dir(&self, log_dir: &Path) -> io::Result<(PathBuf, bool)> {
        std::fs::create_dir_all(log_dir)?;
        let path = std::path::absolute(log_dir.join(LOG_FILE_NAME))?;
        let mut slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if slot.as_ref().is_some_and(|f| f.path() == path) {
            return Ok((path, false));
        }
        *slot = Some(RotatingFile::open(&path, MAX_BYTES, BACKUP_COUNT)?);
        Ok((path, true))
    }

    /// Test hook: a sink with custom rotation limits.
    pub fn with_file(file: RotatingFile) -> FileSink {
        FileSink(Arc::new(Mutex::new(Some(file))))
    }
}

pub struct FileSinkWriter(FileSink);

impl Write for FileSinkWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut slot = (self.0).0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(file) = slot.as_mut() {
            file.write_record(buf)?;
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for FileSink {
    type Writer = FileSinkWriter;
    fn make_writer(&'a self) -> FileSinkWriter {
        FileSinkWriter(self.clone())
    }
}

/// The subscriber: stdout + file sink, both in Python's format.
pub fn subscriber(sink: FileSink) -> impl Subscriber + Send + Sync {
    let filter =
        || EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(DEFAULT_FILTER));
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::fmt::layer()
                .event_format(PyFormat)
                .with_ansi(false)
                .with_writer(io::stdout)
                .with_filter(filter()),
        )
        .with(
            tracing_subscriber::fmt::layer()
                .event_format(PyFormat)
                .with_ansi(false)
                .with_writer(sink)
                .with_filter(filter()),
        )
}

static SINK: OnceLock<FileSink> = OnceLock::new();

/// `setup_logger()`: installs the global subscriber and the panic hook.
/// Idempotent (later calls do nothing).
pub fn init_logging() {
    let mut first = false;
    let sink = SINK.get_or_init(|| {
        first = true;
        FileSink::default()
    });
    if !first {
        return;
    }
    if tracing::subscriber::set_global_default(subscriber(sink.clone())).is_err() {
        return; // another subscriber (e.g. a test harness) is already installed
    }
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let location = info
            .location()
            .map(|l| format!("{}:{}", l.file(), l.line()))
            .unwrap_or_default();
        let payload = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| (*s).to_owned())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "<non-string panic payload>".to_owned());
        tracing::error!("panic at {location}: {payload}");
        default_hook(info);
    }));
    tracing::info!("Application logger initialised");
}

/// `configure_file_logging(log_dir)`: start (or move) the log file. Returns
/// its path, or `None` when logging isn't initialised or the dir is unusable
/// (never fails startup, like Python).
pub fn configure_file_logging(log_dir: &Path) -> Option<PathBuf> {
    let sink = SINK.get()?;
    match sink.set_dir(log_dir) {
        Ok((path, changed)) => {
            if changed {
                tracing::info!("File logging enabled at: {}", path.display());
            }
            Some(path)
        }
        Err(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_and_rotation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(LOG_FILE_NAME);
        let sink = FileSink::with_file(RotatingFile::open(&path, 300, 2).unwrap());
        tracing::subscriber::with_default(subscriber(sink), || {
            for i in 0..12 {
                tracing::info!(target: "omoide_config::x", "record number {i}");
            }
            tracing::warn!(target: "omoide_db", "careful");
        });
        let current = std::fs::read_to_string(&path).unwrap();
        let line = current.lines().last().unwrap();
        // 2026-12-06 12:16:21,435 app WARNING [logging.rs:NNN] careful
        let re_ok = line.len() > 23
            && line.as_bytes()[19] == b','
            && line[23..].starts_with(" app WARNING [logging.rs:")
            && line.ends_with("] careful");
        assert!(re_ok, "{line:?}");
        assert!(dir.path().join("omoide.log.1").exists());
        assert!(dir.path().join("omoide.log.2").exists());
        assert!(
            !dir.path().join("omoide.log.3").exists(),
            "backup_count = 2"
        );
        for f in ["omoide.log", "omoide.log.1", "omoide.log.2"] {
            let len = std::fs::metadata(dir.path().join(f)).unwrap().len();
            assert!(len < 300, "{f}: {len}");
        }
    }

    #[test]
    fn sink_retargets_once_per_dir() {
        let dir = tempfile::tempdir().unwrap();
        let sink = FileSink::default();
        let (p1, changed1) = sink.set_dir(&dir.path().join("a")).unwrap();
        let (_, changed2) = sink.set_dir(&dir.path().join("a")).unwrap();
        let (p3, changed3) = sink.set_dir(&dir.path().join("b").join("logs")).unwrap();
        assert!(changed1 && !changed2 && changed3);
        assert!(p1.ends_with("a/omoide.log") || p1.ends_with(r"a\omoide.log"));
        assert!(p3.parent().unwrap().is_dir());
    }
}
