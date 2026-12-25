//! Making videos playable in the browser (`app/conversion.py`): which files
//! need converting, file conversion into an MP4 next to the target (moved
//! into place only on success) and the on-the-fly stream.
//!
//! The database half (`convert_media`'s path update) and the tasks live in
//! `omoide-tasks::conversion`.

use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Child, ExitStatus, Stdio};

use crate::accel::AccelConfig;
use crate::probe::{FFPROBE_TIMEOUT, ffprobe_json};
use crate::process::silent_command;
use crate::pyfs::{py_stem, py_suffix};

const PLAYABLE_VIDEO_CODECS: [&str; 4] = ["h264", "vp8", "vp9", "av1"];
const PLAYABLE_AUDIO_CODECS: [&str; 5] = ["aac", "mp3", "opus", "vorbis", "flac"];
const PLAYABLE_CONTAINERS: [&str; 5] = [".mp4", ".m4v", ".mov", ".webm", ".mkv"];

/// Shared by file conversion and streaming so both produce the same output.
/// libx264 refuses odd sizes, so the crop drops the last column or row there.
const OUTPUT_ARGS: [&str; 10] = [
    "-map",
    "0:v:0",
    "-map",
    "0:a:0?",
    "-vf",
    "crop=trunc(iw/2)*2:trunc(ih/2)*2",
    "-pix_fmt",
    "yuv420p",
    "-c:a",
    "aac",
];

/// `ConversionError` and the `PermissionError`/`OSError`s the tasks catch;
/// the message is what the task records as the failure reason.
#[derive(Debug, thiserror::Error)]
pub enum ConversionError {
    #[error("{0}")]
    Failed(String),
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    NotWritable(String),
}

/// `is_browser_playable(path)`: a playable container whose first video
/// stream (and first audio stream, if any) the browser decodes.
pub fn is_browser_playable(path: &Path) -> bool {
    if !PLAYABLE_CONTAINERS.contains(&py_suffix(path).to_lowercase().as_str()) {
        return false;
    }
    let Some(info) = ffprobe_json(path, FFPROBE_TIMEOUT) else {
        return false;
    };
    let streams = info
        .get("streams")
        .and_then(|s| s.as_array())
        .cloned()
        .unwrap_or_default();
    let first_codec = |kind: &str| {
        streams
            .iter()
            .find(|s| s.get("codec_type").and_then(|t| t.as_str()) == Some(kind))
            .map(|s| {
                s.get("codec_name")
                    .and_then(|c| c.as_str())
                    .map(str::to_owned)
            })
    };
    match first_codec("video") {
        Some(Some(codec)) if PLAYABLE_VIDEO_CODECS.contains(&codec.as_str()) => {}
        _ => return false,
    }
    match first_codec("audio") {
        None => true,
        Some(codec) => codec.is_some_and(|c| PLAYABLE_AUDIO_CODECS.contains(&c.as_str())),
    }
}

/// `converted_copy_path(media_id)`: the playable copy when the original is
/// kept.
pub fn converted_copy_path(omoide_dir: &Path, media_id: i64) -> PathBuf {
    omoide_dir.join("converted").join(format!("{media_id}.mp4"))
}

pub fn existing_converted_copy(omoide_dir: &Path, media_id: i64) -> Option<PathBuf> {
    let p = converted_copy_path(omoide_dir, media_id);
    p.is_file().then_some(p)
}

fn duration_seconds(path: &Path) -> f64 {
    let Some(info) = ffprobe_json(path, FFPROBE_TIMEOUT) else {
        return 0.0;
    };
    match info.get("format").and_then(|f| f.get("duration")) {
        Some(serde_json::Value::String(s)) => s.trim().parse().unwrap_or(0.0),
        Some(serde_json::Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        _ => 0.0,
    }
}

/// `Popen.returncode`: Windows exit codes are unsigned, signals negative.
fn py_returncode(status: ExitStatus) -> i64 {
    #[cfg(windows)]
    {
        i64::from(status.code().unwrap_or(-1) as u32)
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        status
            .code()
            .map(i64::from)
            .or_else(|| status.signal().map(|s| -i64::from(s)))
            .unwrap_or(-1)
    }
}

/// `target.with_name(target.stem + ".partial.mp4")`.
fn partial_path(target: &Path) -> PathBuf {
    let stem = py_stem(target);
    target.with_file_name(format!("{stem}.partial.mp4"))
}

/// `Path.with_suffix(".mp4")`.
pub fn with_mp4_suffix(path: &Path) -> PathBuf {
    path.with_file_name(format!("{}.mp4", py_stem(path)))
}

/// `_available_name(path)`: `path`, or `name (1).mp4` etc. when taken.
pub fn available_name(path: &Path) -> PathBuf {
    if !path.exists() {
        return path.to_path_buf();
    }
    let (stem, suffix) = (py_stem(path), py_suffix(path));
    (1..)
        .map(|i| path.with_file_name(format!("{stem} ({i}){suffix}")))
        .find(|c| !c.exists())
        .expect("unbounded")
}

/// Kills the child unless it has exited, and removes the partial file.
struct Cleanup<'a> {
    child: Child,
    partial: &'a Path,
}

impl Drop for Cleanup<'_> {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        let _ = std::fs::remove_file(self.partial);
    }
}

/// `convert_file(source, target, on_progress, cancelled)`: ffmpeg into
/// `<target stem>.partial.mp4`, replaced onto `target` on success; progress
/// in percent (≤ 99) from `-progress pipe:1`'s `out_time_us`. A cancel
/// (checked per progress line) kills ffmpeg.
///
/// A hardware encoder that fails on a file (size limits, session caps,
/// unsupported input) is retried once with software decoding and `libx264`,
/// which is what every conversion used before the encoder probe was fixed
/// (F80).
pub fn convert_file(
    ffmpeg: Option<&Path>,
    accel: &AccelConfig,
    source: &Path,
    target: &Path,
    mut on_progress: Option<&mut dyn FnMut(i64)>,
    cancelled: &dyn Fn() -> bool,
) -> Result<(), ConversionError> {
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let ffmpeg = ffmpeg.ok_or_else(|| {
        ConversionError::Failed(
            "ffmpeg is required to convert videos but could not be located.".into(),
        )
    })?;
    let duration_us = duration_seconds(source) * 1_000_000.0;
    let attempt = |accel: &AccelConfig, progress: Option<&mut dyn FnMut(i64)>| {
        run_conversion(
            ffmpeg,
            accel,
            source,
            target,
            duration_us,
            progress,
            cancelled,
        )
    };
    match attempt(accel, on_progress.as_mut().map(|f| &mut **f as _)) {
        Err(ConversionError::Failed(error)) if accel.video_encoder.is_some() && !cancelled() => {
            tracing::warn!(
                encoder = accel.video_encoder.as_deref(),
                source = %source.display(),
                "Hardware conversion failed, retrying with libx264: {error}"
            );
            attempt(&AccelConfig::default(), on_progress)
        }
        result => result,
    }
}

fn run_conversion(
    ffmpeg: &Path,
    accel: &AccelConfig,
    source: &Path,
    target: &Path,
    duration_us: f64,
    mut on_progress: Option<&mut dyn FnMut(i64)>,
    cancelled: &dyn Fn() -> bool,
) -> Result<(), ConversionError> {
    let partial = partial_path(target);
    let mut cmd = silent_command(ffmpeg);
    cmd.arg("-nostdin")
        .args(&accel.hwaccel_args)
        .arg("-i")
        .arg(source)
        .args(["-c:v", accel.video_encoder.as_deref().unwrap_or("libx264")])
        .args(OUTPUT_ARGS)
        .args([
            "-movflags",
            "use_metadata_tags+faststart",
            "-progress",
            "pipe:1",
            "-nostats",
            "-y",
        ])
        .arg(&partial);
    tracing::info!("Converting {} -> {}", source.display(), target.display());
    // stderr goes to a file: a pipe only read at the end deadlocks ffmpeg
    // once a broken file produces enough warnings.
    let mut errors = tempfile::tempfile()?;
    let child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::from(errors.try_clone()?))
        .spawn()?;
    let mut guard = Cleanup {
        child,
        partial: &partial,
    };
    let stdout = guard.child.stdout.take().expect("piped");
    for line in BufReader::new(stdout).split(b'\n') {
        let line = line?;
        if cancelled() {
            let _ = guard.child.kill();
            return Err(ConversionError::Failed("Conversion cancelled.".into()));
        }
        let line = String::from_utf8_lossy(&line);
        let (key, value) = line.trim().split_once('=').unwrap_or((line.trim(), ""));
        if key == "out_time_us"
            && !value.is_empty()
            && value.bytes().all(|b| b.is_ascii_digit())
            && duration_us > 0.0
            && let Some(cb) = on_progress.as_mut()
        {
            let v: f64 = value.parse().unwrap_or(0.0);
            cb(((v / duration_us * 100.0) as i64).min(99));
        }
    }
    let status = guard.child.wait()?;
    if !status.success() {
        errors.seek(SeekFrom::Start(0))?;
        let mut bytes = Vec::new();
        errors.read_to_end(&mut bytes)?;
        let text = String::from_utf8_lossy(&bytes);
        let n = text.chars().count();
        let tail: String = text.chars().skip(n.saturating_sub(2000)).collect();
        return Err(ConversionError::Failed(format!(
            "ffmpeg failed (exit {}): {tail}",
            py_returncode(status)
        )));
    }
    std::fs::rename(&partial, target)?;
    Ok(())
}

/// The on-the-fly conversion of [`stream_converted`]: a fragmented MP4 on
/// ffmpeg's stdout; dropping it kills ffmpeg.
pub struct ConvertedStream {
    child: Child,
}

impl Read for ConvertedStream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self.child.stdout.as_mut() {
            Some(out) => out.read(buf),
            None => Ok(0),
        }
    }
}

impl Drop for ConvertedStream {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}

/// `stream_converted(source, start_seconds)`: libx264 veryfast/crf 23 from
/// `start_seconds` (seeking starts a new stream).
pub fn stream_converted(
    ffmpeg: Option<&Path>,
    source: &Path,
    start_seconds: f64,
) -> Result<ConvertedStream, ConversionError> {
    let ffmpeg = ffmpeg.ok_or_else(|| {
        ConversionError::Failed(
            "ffmpeg is required to convert videos but could not be located.".into(),
        )
    })?;
    let child = silent_command(ffmpeg)
        .args(["-nostdin", "-hide_banner", "-loglevel", "error", "-ss"])
        .arg(format!("{:.3}", start_seconds.max(0.0)))
        .arg("-i")
        .arg(source)
        .args(["-c:v", "libx264", "-preset", "veryfast", "-crf", "23"])
        .args(OUTPUT_ARGS)
        .args([
            "-movflags",
            "frag_keyframe+empty_moov+default_base_moof",
            "-f",
            "mp4",
            "pipe:1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    Ok(ConvertedStream { child })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(dir: &Path, name: &str, size: &str) -> Option<(PathBuf, PathBuf)> {
        let ffmpeg = crate::ffmpeg::which("ffmpeg")?;
        let path = dir.join(name);
        let status = std::process::Command::new(&ffmpeg)
            .args(["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i"])
            .arg(format!("testsrc2=s={size}:r=10:d=1"))
            .args(["-c:v", "libx264", "-pix_fmt", "yuv420p"])
            .arg(&path)
            .status()
            .ok()?;
        status.success().then_some((ffmpeg, path))
    }

    fn video_size(path: &Path) -> (i64, i64) {
        let info = ffprobe_json(path, FFPROBE_TIMEOUT).unwrap();
        let stream = &info["streams"][0];
        (
            stream["width"].as_i64().unwrap(),
            stream["height"].as_i64().unwrap(),
        )
    }

    #[test]
    fn failed_hardware_encoder_falls_back_to_libx264() {
        let dir = tempfile::tempdir().unwrap();
        let Some((ffmpeg, source)) = clip(dir.path(), "in.mp4", "64x48") else {
            return;
        };
        let broken = AccelConfig {
            hwaccel_args: Vec::new(),
            video_encoder: Some("h264_not_an_encoder".into()),
        };
        let target = dir.path().join("out/1.mp4");
        convert_file(Some(&ffmpeg), &broken, &source, &target, None, &|| false).unwrap();
        assert_eq!(video_size(&target), (64, 48));
        assert!(!partial_path(&target).exists());
        // a cancelled conversion is not retried
        let cancelled = dir.path().join("out/2.mp4");
        assert!(convert_file(Some(&ffmpeg), &broken, &source, &cancelled, None, &|| true).is_err());
        assert!(!cancelled.exists());
    }

    #[test]
    fn odd_sizes_are_converted_and_streamed() {
        let dir = tempfile::tempdir().unwrap();
        let Some(ffmpeg) = crate::ffmpeg::which("ffmpeg") else {
            return;
        };
        let odd = dir.path().join("odd.gif");
        let status = std::process::Command::new(&ffmpeg)
            .args(["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i"])
            .arg("testsrc=s=65x49:r=10:d=1")
            .arg(&odd)
            .status()
            .unwrap();
        assert!(status.success());
        assert_eq!(video_size(&odd), (65, 49));

        let target = dir.path().join("out/1.mp4");
        let software = AccelConfig::default();
        convert_file(Some(&ffmpeg), &software, &odd, &target, None, &|| false).unwrap();
        assert_eq!(video_size(&target), (64, 48));

        let mut streamed = Vec::new();
        stream_converted(Some(&ffmpeg), &odd, 0.0)
            .unwrap()
            .read_to_end(&mut streamed)
            .unwrap();
        assert!(!streamed.is_empty());
    }

    /// L2: real conversions with the encoder the probe selects on this host;
    /// a frame wider than NVENC's 4096 px limit takes the software fallback.
    #[test]
    fn detected_hardware_encoder_converts_and_falls_back() {
        let dir = tempfile::tempdir().unwrap();
        let Some((ffmpeg, normal)) = clip(dir.path(), "normal.mp4", "1280x720") else {
            return;
        };
        let accel = crate::accel::get_ffmpeg_accel_config(true, || Some(ffmpeg.clone()));
        eprintln!("selected {accel:?}");
        let (_, wide) = clip(dir.path(), "wide.mp4", "4608x256").unwrap();
        for (source, size) in [(normal, (1280, 720)), (wide, (4608, 256))] {
            let target = dir.path().join("out").join(source.file_name().unwrap());
            convert_file(Some(&ffmpeg), &accel, &source, &target, None, &|| false).unwrap();
            assert_eq!(video_size(&target), size);
        }
    }

    #[test]
    fn python_path_parts() {
        assert_eq!(
            partial_path(Path::new("c/12.mp4")),
            Path::new("c/12.partial.mp4")
        );
        assert_eq!(
            with_mp4_suffix(Path::new("d/x.b.avi")),
            Path::new("d/x.b.mp4")
        );
        assert_eq!(
            with_mp4_suffix(Path::new("d/noext")),
            Path::new("d/noext.mp4")
        );
        assert_eq!(
            with_mp4_suffix(Path::new("d/.mov")),
            Path::new("d/.mov.mp4")
        );
    }

    #[test]
    fn available_name_counts_up() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("v.mp4");
        assert_eq!(available_name(&p), p);
        std::fs::write(&p, b"").unwrap();
        std::fs::write(dir.path().join("v (1).mp4"), b"").unwrap();
        assert_eq!(available_name(&p), dir.path().join("v (2).mp4"));
    }
}
