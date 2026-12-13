//! `ffprobe -show_format -show_streams` as JSON: a port of
//! `app/media_files.py::_ffprobe_json`.

use std::path::Path;
use std::time::Duration;

use serde_json::Value;

use crate::ffmpeg::ffprobe_binary;
use crate::process::run_silent;

/// Python's default `timeout=15`.
pub const FFPROBE_TIMEOUT: Duration = Duration::from_secs(15);

/// `_ffprobe_json(path, timeout)`: the parsed probe, or `None` (logged as a
/// warning) when ffprobe fails, times out or prints invalid JSON. On Windows
/// a failed probe is retried with a `file:` URL, which gets past paths
/// ffprobe can't open directly.
pub fn ffprobe_json(path: &Path, timeout: Duration) -> Option<Value> {
    let arg = path.as_os_str();
    let mut err = match run(arg, timeout) {
        Ok(data) => return Some(data),
        Err(err) => err,
    };
    if cfg!(windows) {
        let encoded = file_url(path);
        if encoded.as_str() != arg {
            match run(encoded.as_ref(), timeout) {
                Ok(data) => return Some(data),
                Err(e) => err = e,
            }
        }
    }
    if !err.is_empty() {
        tracing::warn!("ffprobe failed for {}: {err}", path.display());
    }
    None
}

fn run(arg: &std::ffi::OsStr, timeout: Duration) -> Result<Value, String> {
    let args: [&std::ffi::OsStr; 7] = [
        "-v".as_ref(),
        "error".as_ref(),
        "-print_format".as_ref(),
        "json".as_ref(),
        "-show_format".as_ref(),
        "-show_streams".as_ref(),
        arg,
    ];
    let binary = ffprobe_binary().ok_or("ffprobe is not installed or on PATH")?;
    let output = run_silent(binary, args, timeout).map_err(|e| e.to_string())?;
    if !output.success() {
        let stderr = output.stderr.trim();
        return Err(if stderr.is_empty() {
            format!("ffprobe exited with {}", output.code())
        } else {
            stderr.to_owned()
        });
    }
    let text = if output.stdout.is_empty() {
        "{}"
    } else {
        &output.stdout
    };
    serde_json::from_str(text).map_err(|e| format!("invalid ffprobe output: {e}"))
}

/// `"file:" + urllib.parse.quote(path.as_posix(), safe="/:")`.
fn file_url(path: &Path) -> String {
    let posix = path.to_string_lossy().replace('\\', "/");
    let mut out = String::from("file:");
    for &b in posix.as_bytes() {
        if b.is_ascii_alphanumeric() || b"_.-~/:".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_url_quotes_like_urllib() {
        assert_eq!(
            file_url(Path::new(r"C:\Fotos\Ä b#1 (2).mp4")),
            "file:C:/Fotos/%C3%84%20b%231%20%282%29.mp4"
        );
        assert_eq!(file_url(Path::new("/a/b~c_d.e-f")), "file:/a/b~c_d.e-f");
    }
}
