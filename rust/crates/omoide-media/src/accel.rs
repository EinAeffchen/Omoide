//! Hardware video encoder selection: a port of
//! `app/accelerators.py::get_ffmpeg_accel_config` and its helpers.
//!
//! Candidates in order: `h264_nvenc`/`cuda`, `h264_qsv`/`qsv`,
//! `h264_videotoolbox`/`videotoolbox`, `h264_amf`/`d3d11va`. The first
//! encoder that ffmpeg lists and that encodes one 256×256 black frame (first
//! without, then with its `-hwaccel`) wins.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use crate::process::run_silent;

/// Python's `timeout=8` for queries and probes.
const QUERY_TIMEOUT: Duration = Duration::from_secs(8);

const CANDIDATES: [(&str, &str); 4] = [
    ("h264_nvenc", "cuda"),
    ("h264_qsv", "qsv"),
    ("h264_videotoolbox", "videotoolbox"),
    ("h264_amf", "d3d11va"),
];

/// `FFmpegAccelConfig`: extra input args (`-hwaccel X`) and the video
/// encoder; both empty for software encoding.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccelConfig {
    pub hwaccel_args: Vec<String>,
    pub video_encoder: Option<String>,
}

/// `_run_ffmpeg_query`: stdout, or `""` on any failure (logged at debug).
fn run_query(ffmpeg: &Path, args: &[&str]) -> String {
    match run_silent(ffmpeg, args, QUERY_TIMEOUT) {
        Ok(out) if out.success() => out.stdout,
        Ok(out) => {
            tracing::debug!(
                "ffmpeg query failed (code={}): {}",
                out.code(),
                out.stderr.trim()
            );
            String::new()
        }
        Err(err) => {
            tracing::debug!("ffmpeg query failed: {err}");
            String::new()
        }
    }
}

/// `_parse_ffmpeg_encoders`: the names after the six flag characters
/// (`^\s*[A-Z\.]{6}\s+(\S+)`).
pub fn parse_encoders(text: &str) -> BTreeSet<String> {
    text.lines()
        .filter_map(|line| {
            let rest = line.trim_start();
            let flags = rest.get(..6)?;
            if !flags.bytes().all(|b| b.is_ascii_uppercase() || b == b'.') {
                return None;
            }
            let after = &rest[6..];
            if !after.starts_with(char::is_whitespace) {
                return None;
            }
            after.split_whitespace().next().map(str::to_owned)
        })
        .collect()
}

/// `_parse_ffmpeg_hwaccels`: first word of each line after the
/// "Hardware acceleration methods:" header.
pub fn parse_hwaccels(text: &str) -> BTreeSet<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.to_lowercase().starts_with("hardware acceleration"))
        .filter_map(|l| l.split_whitespace().next().map(str::to_owned))
        .collect()
}

/// `_probe_ffmpeg_encoder`: can this encoder handle a small supported frame?
fn probe_encoder(ffmpeg: &Path, encoder: &str, hwaccel: Option<&str>) -> bool {
    let mut args = vec!["-hide_banner", "-loglevel", "error"];
    if let Some(hwaccel) = hwaccel {
        args.extend(["-hwaccel", hwaccel]);
    }
    args.extend([
        "-f",
        "lavfi",
        "-i",
        "color=c=black:s=256x256:d=0.1",
        "-frames:v",
        "1",
        "-c:v",
        encoder,
        "-f",
        "null",
        "-",
    ]);
    match run_silent(ffmpeg, &args, QUERY_TIMEOUT) {
        Ok(out) if out.success() => true,
        Ok(out) => {
            let stderr = out.stderr.trim();
            if !stderr.is_empty() {
                tracing::debug!("ffmpeg encoder probe failed for {encoder}: {stderr}");
            }
            false
        }
        Err(err) => {
            tracing::debug!("ffmpeg encoder probe failed: {err}");
            false
        }
    }
}

/// The selection itself, for a known ffmpeg binary.
pub fn detect_accel_config(ffmpeg: &Path) -> AccelConfig {
    let encoders = parse_encoders(&run_query(
        ffmpeg,
        &["-hide_banner", "-loglevel", "error", "-encoders"],
    ));
    if encoders.is_empty() {
        return AccelConfig::default();
    }
    let hwaccels = parse_hwaccels(&run_query(
        ffmpeg,
        &["-hide_banner", "-loglevel", "error", "-hwaccels"],
    ));
    let hwaccel_args = |h: &str| vec!["-hwaccel".to_owned(), h.to_owned()];
    for (encoder, hwaccel) in CANDIDATES {
        if !encoders.contains(encoder) {
            continue;
        }
        let has_hwaccel = hwaccels.contains(hwaccel);
        if probe_encoder(ffmpeg, encoder, None) {
            return AccelConfig {
                hwaccel_args: if has_hwaccel {
                    hwaccel_args(hwaccel)
                } else {
                    Vec::new()
                },
                video_encoder: Some(encoder.to_owned()),
            };
        }
        if has_hwaccel && probe_encoder(ffmpeg, encoder, Some(hwaccel)) {
            return AccelConfig {
                hwaccel_args: hwaccel_args(hwaccel),
                video_encoder: Some(encoder.to_owned()),
            };
        }
    }
    AccelConfig::default()
}

/// `get_ffmpeg_accel_config(prefer_gpu)`, cached per `prefer_gpu` for the
/// process like Python's `lru_cache`. `ffmpeg` is called on the first
/// `prefer_gpu = true` call only (Python: `ensure_ffmpeg_available()`).
pub fn get_ffmpeg_accel_config(
    prefer_gpu: bool,
    ffmpeg: impl FnOnce() -> Option<PathBuf>,
) -> AccelConfig {
    static CACHE: [OnceLock<AccelConfig>; 2] = [OnceLock::new(), OnceLock::new()];
    CACHE[usize::from(prefer_gpu)]
        .get_or_init(|| {
            if !prefer_gpu {
                return AccelConfig::default();
            }
            match ffmpeg() {
                Some(bin) => detect_accel_config(&bin),
                None => AccelConfig::default(),
            }
        })
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_encoder_list() {
        let text = "Encoders:\n V..... = Video\n A..... = Audio\n ------\n V....D libx264              libx264 H.264\n V....D h264_nvenc           NVIDIA NVENC H.264 encoder (codec h264)\n A....D aac                  AAC (Advanced Audio Coding)\n v....D lower                not matched\n V....Dx glued              not matched\n";
        let enc = parse_encoders(text);
        assert!(enc.contains("libx264") && enc.contains("h264_nvenc") && enc.contains("aac"));
        // The legend lines match too, as in Python.
        assert!(enc.contains("="));
        assert!(!enc.contains("lower") && !enc.contains("glued"));
    }

    #[test]
    fn parses_hwaccel_list() {
        let text = "Hardware acceleration methods:\ncuda\ndxva2\n\nqsv\nd3d11va\n";
        let acc = parse_hwaccels(text);
        assert_eq!(
            acc.into_iter().collect::<Vec<_>>(),
            ["cuda", "d3d11va", "dxva2", "qsv"]
        );
    }

    #[test]
    fn cpu_only_skips_probing() {
        let cfg = get_ffmpeg_accel_config(false, || panic!("not called"));
        assert_eq!(cfg, AccelConfig::default());
    }
}
