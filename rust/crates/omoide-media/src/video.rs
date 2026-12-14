//! Video scenes and frames: a port of the video half of `app/frames.py`
//! (`_video_frame_info`, `_detect_scenes_from_keyframes`,
//! `_detect_video_scenes`, `_limit_scene_results`, `_split_by_frames`,
//! `_extract_frames_at`, `split_video`) and the frame grabbing of
//! `app/phash.py::_generate_video_perceptual_hash`.
//!
//! Python reads container headers and decodes frames with OpenCV
//! (`cv2.VideoCapture`) and runs PySceneDetect for the full-decode fallback.
//! Here everything goes through the ffmpeg/ffprobe binaries, replicating
//! OpenCV's rules: frame count and fps from the header
//! ([`container_info`]), `POS_MSEC` seeks landing on frame
//! `trunc(t·fps + 0.5)`, and the luma of `COLOR_BGR2YUV`.
//!
//! Scene thumbnails are encoded here ([`scene_thumbnail_jpeg`]); where they
//! go is the caller's: [`SaveThumb`] receives the JPEG and returns the
//! stored thumbnail path; the app passes
//! [`crate::thumbnails::save_scene_thumbnail`].

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use image::{DynamicImage, RgbImage};
use omoide_ml::cv::{Mat, resize_area};
use omoide_ml::phash;
use serde_json::Value;
use turbojpeg::{Compressor, Image as TjImage, PixelFormat, Subsamp};

use crate::decode::decode_jpeg_color;
use crate::frames::fit_processing_size;
use crate::probe::{FFPROBE_TIMEOUT, ffprobe_json};
use crate::process::{drain, lossy, run_silent_bytes, silent_command};

/// `_SCENE_MIN_LEN_FRAMES`: the minimum scene length (frames).
pub const SCENE_MIN_LEN_FRAMES: i64 = 500;
/// `_SCENE_MIN_USEFUL_SCENES`: `split_video` uses detected scenes only from
/// this many on.
pub const SCENE_MIN_USEFUL_SCENES: usize = 3;
/// `_SCENE_HIST_MIN_CORRELATION`, PySceneDetect's
/// `HistogramDetector(threshold=0.2)` (`1 - 0.2`).
pub const SCENE_HIST_MIN_CORRELATION: f64 = 0.8;
/// `_KEYFRAME_SAMPLE_SIZE`.
pub const KEYFRAME_SAMPLE_SIZE: (usize, usize) = (160, 90);
/// `FRAME_EXTRACT_CHUNK_SIZE`: inputs per batched ffmpeg process.
pub const FRAME_EXTRACT_CHUNK_SIZE: usize = 16;
/// `FRAME_EXTRACT_MAX_PROCESSES`.
pub const FRAME_EXTRACT_MAX_PROCESSES: usize = 4;
/// Scene thumbnails are at most this wide (`target_width`).
pub const SCENE_THUMB_WIDTH: u32 = 360;
/// `cv2.imwrite`'s default JPEG quality.
const SCENE_THUMB_QUALITY: i32 = 95;
/// `_generate_video_perceptual_hash`'s `target_samples`.
const PHASH_TARGET_SAMPLES: i64 = 8;
/// `_limit_scene_results` defaults.
const LIMIT_MAX_TOTAL: usize = 50;
const LIMIT_MIN_TOTAL: usize = 3;
const LIMIT_DENSITY_WINDOW_SECONDS: f64 = 5.0;

/// `settings.video` (the fields video splitting reads).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VideoSettings {
    pub auto_scene_detection: bool,
    pub max_frames_per_video: i64,
    pub scene_detection_frame_skip: i64,
}

impl Default for VideoSettings {
    fn default() -> Self {
        Self {
            auto_scene_detection: true,
            max_frames_per_video: 30,
            scene_detection_frame_skip: 2,
        }
    }
}

/// PySceneDetect's `FrameTimecode`: an exact frame number at a frame rate.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Timecode {
    pub frame: i64,
    pub fps: f64,
}

impl Timecode {
    pub fn from_frame(frame: i64, fps: f64) -> Self {
        Self { frame, fps }
    }

    /// `FrameTimecode(timecode=seconds, fps=fps)`: `round(seconds * fps)`
    /// with Python's half-to-even rounding.
    pub fn from_seconds(seconds: f64, fps: f64) -> Self {
        Self {
            frame: (seconds * fps).round_ties_even() as i64,
            fps,
        }
    }

    /// `get_seconds()`.
    pub fn seconds(&self) -> f64 {
        self.frame as f64 / self.fps
    }
}

/// A detected scene: `(start, end)`.
pub type TimecodePair = (Timecode, Timecode);

/// One extracted scene frame (`(Scene, frame_rgb)` in Python).
#[derive(Debug, Clone)]
pub struct VideoScene {
    pub start_time: f64,
    pub end_time: f64,
    /// What [`SaveThumb`] returned for the scene thumbnail.
    pub thumbnail_path: String,
    /// RGB at processing size ([`fit_processing_size`]).
    pub frame: RgbImage,
}

/// Stores a scene thumbnail: `(timestamp index, JPEG bytes)` → the
/// thumbnail path recorded on the scene (Python: `get_thumb_folder(thumb_dir
/// / "scenes") / f"{media_id}_frame_{idx}.jpg"`, relative to `thumb_dir`).
/// Python records the path even when `cv2.imwrite` fails.
pub type SaveThumb<'a> = &'a (dyn Fn(usize, &[u8]) -> String + Sync);

#[derive(Debug, thiserror::Error)]
pub enum VideoError {
    /// PySceneDetect's `open_video` failed (unreadable file, no frame rate).
    #[error("could not open video {}: {reason}", path.display())]
    Open { path: PathBuf, reason: String },
}

// ---------------------------------------------------------------------------
// Container header (cv2.VideoCapture properties)
// ---------------------------------------------------------------------------

/// `CAP_PROP_FRAME_COUNT` and `CAP_PROP_FPS` of OpenCV's FFmpeg backend,
/// derived from an ffprobe JSON. Both 0 when the file can't be opened.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ContainerInfo {
    pub frame_count: i64,
    pub fps: f64,
}

/// OpenCV: the first video stream; fps = `av_guess_frame_rate` (the
/// `r_frame_rate`, or `avg_frame_rate` when that is below 70 and
/// `r_frame_rate` above 210); frame count = the stream's `nb_frames`, else
/// `floor(duration · fps + 0.5)` with the format duration (stream duration
/// when that is missing).
pub fn container_info(probe: Option<&Value>) -> ContainerInfo {
    let Some(probe) = probe else {
        return ContainerInfo::default();
    };
    let streams = probe.get("streams").and_then(Value::as_array);
    let Some(stream) = streams.and_then(|s| {
        s.iter().find(|st| {
            st.get("codec_type").and_then(Value::as_str) == Some("video")
                && st
                    .pointer("/disposition/attached_pic")
                    .and_then(Value::as_i64)
                    != Some(1)
        })
    }) else {
        return ContainerInfo::default();
    };
    let rational = |key: &str| -> (i64, i64) {
        stream
            .get(key)
            .and_then(Value::as_str)
            .and_then(|s| s.split_once('/'))
            .and_then(|(n, d)| Some((n.trim().parse().ok()?, d.trim().parse().ok()?)))
            .unwrap_or((0, 0))
    };
    let q2d = |(n, d): (i64, i64)| if d == 0 { 0.0 } else { n as f64 / d as f64 };
    let mut fr = rational("r_frame_rate");
    let avg = rational("avg_frame_rate");
    if avg.0 > 0 && avg.1 > 0 && fr.0 > 0 && fr.1 > 0 && q2d(avg) < 70.0 && q2d(fr) > 210.0 {
        fr = avg;
    }
    let fps = q2d(fr);
    let number = |v: Option<&Value>| -> Option<f64> {
        match v? {
            Value::String(s) => s.trim().parse().ok(),
            Value::Number(n) => n.as_f64(),
            _ => None,
        }
    };
    let mut nb_frames = number(stream.get("nb_frames")).unwrap_or(0.0) as i64;
    if nb_frames == 0 {
        let mut seconds = number(probe.pointer("/format/duration")).unwrap_or(0.0);
        if seconds < 0.000025 {
            seconds = number(stream.get("duration")).unwrap_or(0.0);
        }
        nb_frames = (seconds * fps + 0.5).floor() as i64;
    }
    ContainerInfo {
        frame_count: nb_frames,
        fps,
    }
}

/// `_video_frame_info(path, media)`: `(total_frames, fps)`; a missing frame
/// count falls back to `int(media.duration · fps)`.
pub fn video_frame_info(info: ContainerInfo, media_duration: Option<f64>) -> (i64, f64) {
    let mut total = info.frame_count;
    let duration = media_duration.unwrap_or(0.0);
    if total <= 0 && duration != 0.0 && info.fps > 0.0 {
        total = (duration * info.fps) as i64;
    }
    (total.max(0), info.fps)
}

fn probe_container(path: &Path) -> ContainerInfo {
    container_info(ffprobe_json(path, FFPROBE_TIMEOUT).as_ref())
}

// ---------------------------------------------------------------------------
// Histograms (cv2.calcHist / normalize / compareHist)
// ---------------------------------------------------------------------------

/// `cv2.normalize(cv2.calcHist([luma], [0], None, [256], [0, 256]))`:
/// 256 bin counts scaled to unit L2 norm (scale computed in double, applied
/// in float like `convertTo`).
fn luma_histogram(luma: impl IntoIterator<Item = u8>) -> [f32; 256] {
    let mut counts = [0f32; 256];
    for v in luma {
        counts[usize::from(v)] += 1.0;
    }
    let norm = counts
        .iter()
        .map(|&c| f64::from(c) * f64::from(c))
        .sum::<f64>()
        .sqrt();
    if norm > 0.0 {
        let scale = (1.0 / norm) as f32;
        for c in &mut counts {
            *c *= scale;
        }
    }
    counts
}

/// `cv2.compareHist(a, b, cv2.HISTCMP_CORREL)`.
fn compare_hist_correl(a: &[f32; 256], b: &[f32; 256]) -> f64 {
    let (mut s1, mut s2, mut s11, mut s22, mut s12) = (0f64, 0f64, 0f64, 0f64, 0f64);
    for (&x, &y) in a.iter().zip(b) {
        let (x, y) = (f64::from(x), f64::from(y));
        s12 += x * y;
        s1 += x;
        s11 += x * x;
        s2 += y;
        s22 += y * y;
    }
    let scale = 1.0 / 256.0;
    let num = s12 - s1 * s2 * scale;
    let denom2 = (s11 - s1 * s1 * scale) * (s22 - s2 * s2 * scale);
    if denom2.abs() > f64::EPSILON {
        num / denom2.sqrt()
    } else {
        1.0
    }
}

/// The Y of OpenCV's `COLOR_BGR2YUV` (8-bit fixed point, BT.601).
fn opencv_luma(r: u8, g: u8, b: u8) -> u8 {
    ((u32::from(r) * 4899 + u32::from(g) * 9617 + u32::from(b) * 1868 + (1 << 13)) >> 14) as u8
}

// ---------------------------------------------------------------------------
// Streaming ffmpeg
// ---------------------------------------------------------------------------

struct Streamed {
    status: ExitStatus,
    stderr: Vec<u8>,
}

/// Runs ffmpeg with stdout handed to `read` (stderr drained on a thread, the
/// way Python spools it to a temp file) and kills it after `timeout`
/// (`threading.Timer(..., proc.kill)`). stdout is closed once `read`
/// returns, so a reader that stops early never deadlocks the child.
fn stream_ffmpeg(
    ffmpeg: &Path,
    args: &[OsString],
    timeout: Option<Duration>,
    read: impl FnOnce(&mut dyn Read),
) -> std::io::Result<Streamed> {
    let mut child = silent_command(ffmpeg)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut stdout = child.stdout.take().expect("piped stdout");
    let stderr = drain(child.stderr.take());
    let child = Arc::new(Mutex::new(child));
    let (stop, stopped) = mpsc::channel::<()>();
    let watchdog = timeout.map(|timeout| {
        let child = Arc::clone(&child);
        thread::spawn(move || {
            if let Err(mpsc::RecvTimeoutError::Timeout) = stopped.recv_timeout(timeout) {
                let _ = child.lock().map(|mut c| c.kill());
            }
        })
    });
    read(&mut stdout);
    drop(stdout);
    let _ = stop.send(());
    if let Some(w) = watchdog {
        let _ = w.join();
    }
    let status = child.lock().expect("child lock").wait()?;
    Ok(Streamed {
        status,
        stderr: stderr.join().unwrap_or_default(),
    })
}

/// `proc.stdout.read(n)`: reads until `buf` is full or EOF; the byte count.
fn read_full(r: &mut dyn Read, buf: &mut [u8]) -> usize {
    let mut filled = 0;
    while filled < buf.len() {
        match r.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    filled
}

/// One binary PPM (`P6`, maxval 255) from a stream; `None` at EOF or on a
/// malformed frame.
fn read_ppm(r: &mut impl BufRead) -> Option<RgbImage> {
    let mut tokens = [0u32; 3];
    let mut magic = [0u8; 2];
    if read_full(r, &mut magic) < 2 || &magic != b"P6" {
        return None;
    }
    for token in &mut tokens {
        let mut value: Option<u32> = None;
        loop {
            let mut byte = [0u8; 1];
            if r.read(&mut byte).ok()? == 0 {
                return None;
            }
            match byte[0] {
                b'0'..=b'9' => {
                    value = Some(value.unwrap_or(0) * 10 + u32::from(byte[0] - b'0'));
                }
                b if b.is_ascii_whitespace() => {
                    if value.is_some() {
                        break;
                    }
                }
                _ => return None,
            }
        }
        *token = value?;
    }
    let [w, h, maxval] = tokens;
    if maxval != 255 {
        return None;
    }
    let mut data = vec![0u8; w as usize * h as usize * 3];
    if read_full(r, &mut data) < data.len() {
        return None;
    }
    RgbImage::from_raw(w, h, data)
}

/// Python's `f"{ts}"` for the timestamps on ffmpeg's command line.
fn py_float(v: f64) -> String {
    crate::pyfmt::py_repr_f64(v)
}

// ---------------------------------------------------------------------------
// Scene detection
// ---------------------------------------------------------------------------

/// `_detect_scenes_from_keyframes(path, fps, duration)`: cuts on keyframes
/// only (`-skip_frame nokey -discard nokey`, 160×90 gray, timestamps from
/// `showinfo`). `None` when ffmpeg fails or keyframes are too sparse (the
/// caller falls back to the full decode); `Some([])` without cuts.
pub fn detect_scenes_from_keyframes(
    ffmpeg: &Path,
    path: &Path,
    fps: f64,
    duration: f64,
) -> Option<Vec<TimecodePair>> {
    if fps <= 0.0 {
        return None;
    }
    let (width, height) = KEYFRAME_SAMPLE_SIZE;
    let frame_bytes = width * height;
    let min_scene_seconds = SCENE_MIN_LEN_FRAMES as f64 / fps;
    let args: Vec<OsString> = [
        "-hide_banner",
        "-nostats",
        "-loglevel",
        "info",
        "-skip_frame",
        "nokey",
        "-discard",
        "nokey",
        "-an",
        "-sn",
        "-dn",
        "-i",
    ]
    .into_iter()
    .map(OsString::from)
    .chain([path.as_os_str().to_owned()])
    .chain(
        [
            "-vf",
            &format!("scale={width}:{height},showinfo"),
            "-fps_mode",
            "passthrough",
            "-pix_fmt",
            "gray",
            "-f",
            "rawvideo",
            "-",
        ]
        .map(OsString::from),
    )
    .collect();
    let mut histograms: Vec<[f32; 256]> = Vec::new();
    let streamed = stream_ffmpeg(
        ffmpeg,
        &args,
        Some(Duration::from_secs_f64(120.0 + duration.max(0.0))),
        |stdout| {
            let mut buf = vec![0u8; frame_bytes];
            while read_full(stdout, &mut buf) == frame_bytes {
                histograms.push(luma_histogram(buf.iter().copied()));
            }
        },
    );
    let streamed = match streamed {
        Ok(s) => s,
        Err(e) => {
            tracing::debug!("Keyframe scene detection failed to start: {e}");
            return None;
        }
    };
    let stderr = lossy(streamed.stderr);
    let timestamps = showinfo_pts_times(&stderr)?;
    if !streamed.status.success() || timestamps.len() != histograms.len() {
        tracing::debug!(
            "Keyframe scene detection unusable for {} (code={:?}, {} frames, {} timestamps)",
            path.display(),
            streamed.status.code(),
            histograms.len(),
            timestamps.len()
        );
        return None;
    }
    if timestamps.len() < 2 || median_diff(&timestamps) > min_scene_seconds / 2.0 {
        tracing::debug!(
            "Keyframes too sparse for scene detection in {}",
            path.display()
        );
        return None;
    }

    let mut cuts: Vec<f64> = Vec::new();
    let mut last_cut = timestamps[0];
    for i in 1..histograms.len() {
        let correlation = compare_hist_correl(&histograms[i - 1], &histograms[i]);
        if correlation <= SCENE_HIST_MIN_CORRELATION
            && timestamps[i] - last_cut >= min_scene_seconds
        {
            cuts.push(timestamps[i]);
            last_cut = timestamps[i];
        }
    }
    if cuts.is_empty() {
        return Some(Vec::new());
    }
    let end = duration.max(*timestamps.last().expect("≥ 2 timestamps"));
    let mut bounds = vec![0.0];
    bounds.extend(cuts);
    bounds.push(end);
    Some(
        bounds
            .windows(2)
            .map(|w| {
                (
                    Timecode::from_seconds(w[0], fps),
                    Timecode::from_seconds(w[1], fps),
                )
            })
            .collect(),
    )
}

/// `re.findall(r"pts_time:\s*(-?[\d.]+)", stderr)` as floats; `None` where
/// Python's `float()` would raise (e.g. `1.2.3`).
fn showinfo_pts_times(stderr: &str) -> Option<Vec<f64>> {
    let mut out = Vec::new();
    let mut rest = stderr;
    while let Some(pos) = rest.find("pts_time:") {
        rest = &rest[pos + "pts_time:".len()..];
        let value = rest.trim_start();
        let negative = value.starts_with('-');
        let digits = &value[usize::from(negative)..];
        let len = digits
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .unwrap_or(digits.len());
        if len == 0 {
            continue;
        }
        let token = &value[..len + usize::from(negative)];
        out.push(token.parse::<f64>().ok()?);
    }
    Some(out)
}

/// `np.median(np.diff(values))`.
fn median_diff(values: &[f64]) -> f64 {
    let mut diffs: Vec<f64> = values.windows(2).map(|w| w[1] - w[0]).collect();
    diffs.sort_by(f64::total_cmp);
    let n = diffs.len();
    if n % 2 == 1 {
        diffs[n / 2]
    } else {
        (diffs[n / 2 - 1] + diffs[n / 2]) / 2.0
    }
}

/// PySceneDetect's `HistogramDetector(threshold=0.2, min_scene_len=500)`.
struct HistogramDetector {
    last_hist: Option<[f32; 256]>,
    last_scene_cut: Option<i64>,
    min_scene_len: i64,
}

impl HistogramDetector {
    fn new(min_scene_len: i64) -> Self {
        Self {
            last_hist: None,
            last_scene_cut: None,
            min_scene_len,
        }
    }

    /// `process_frame`: the cut at `frame_num`, if any. The first processed
    /// frame (frame 0) is the reference for `min_scene_len`. Fixed (F85): the
    /// original's `if not self._last_scene_cut` also re-armed on frame 0, so
    /// its reference was the first *non-zero* processed frame.
    fn process(&mut self, frame_num: i64, hist: [f32; 256]) -> Option<i64> {
        if self.last_scene_cut.is_none() {
            self.last_scene_cut = Some(frame_num);
        }
        let mut cut = None;
        if let Some(last) = &self.last_hist {
            let diff = compare_hist_correl(last, &hist);
            let last_cut = self.last_scene_cut.unwrap_or(0);
            if diff <= SCENE_HIST_MIN_CORRELATION && frame_num - last_cut >= self.min_scene_len {
                cut = Some(frame_num);
                self.last_scene_cut = Some(frame_num);
            }
        }
        self.last_hist = Some(hist);
        cut
    }
}

/// The full-decode fallback: `SceneManager().detect_scenes(open_video(path),
/// frame_skip)` with `HistogramDetector(threshold=0.2, min_scene_len=500)`
/// and `get_scene_list()`. Frames `0, k, 2k, …` (`k = frame_skip + 1`) are
/// decoded at full size to RGB, reduced to OpenCV's BGR2YUV luma and
/// histogrammed; the last scene ends at the number of decoded frames.
/// `fps` is the container's (`CAP_PROP_FPS`); no cuts → no scenes.
pub fn detect_scenes_full_decode(
    ffmpeg: &Path,
    path: &Path,
    fps: f64,
    frame_skip: u32,
) -> Result<Vec<TimecodePair>, VideoError> {
    let open_err = |reason: String| VideoError::Open {
        path: path.to_owned(),
        reason,
    };
    if fps <= 0.0 {
        return Err(open_err("frame rate unavailable".into()));
    }
    let step = i64::from(frame_skip) + 1;
    let mut args: Vec<OsString> = [
        "-hide_banner",
        "-nostats",
        "-loglevel",
        "verbose",
        "-an",
        "-sn",
        "-dn",
        "-i",
    ]
    .map(OsString::from)
    .to_vec();
    args.push(path.as_os_str().to_owned());
    if step > 1 {
        args.push("-vf".into());
        args.push(format!("select=not(mod(n\\,{step}))").into());
    }
    args.extend(
        [
            "-fps_mode",
            "passthrough",
            "-f",
            "image2pipe",
            "-c:v",
            "ppm",
            // 8-bit like OpenCV's BGR frames: 10-bit video would otherwise
            // give 16-bit PPMs, which `read_ppm` rejects (F357).
            "-pix_fmt",
            "rgb24",
            "-",
        ]
        .map(OsString::from),
    );

    let mut detector = HistogramDetector::new(SCENE_MIN_LEN_FRAMES);
    let mut cuts: Vec<i64> = Vec::new();
    let mut processed: i64 = 0;
    let streamed = stream_ffmpeg(ffmpeg, &args, None, |stdout| {
        let mut reader = BufReader::with_capacity(1 << 20, stdout);
        while let Some(rgb) = read_ppm(&mut reader) {
            let frame_num = processed * step;
            let hist = luma_histogram(rgb.pixels().map(|p| opencv_luma(p[0], p[1], p[2])));
            cuts.extend(detector.process(frame_num, hist));
            processed += 1;
        }
    })
    .map_err(|e| open_err(e.to_string()))?;
    let stderr = lossy(streamed.stderr);
    if processed == 0 && !streamed.status.success() {
        return Err(open_err(
            stderr.trim().lines().last().unwrap_or_default().to_owned(),
        ));
    }
    if cuts.is_empty() {
        return Ok(Vec::new());
    }
    let last_processed = (processed - 1) * step;
    let decoded = frames_decoded(&stderr).unwrap_or(last_processed + 1);
    cuts.sort_unstable();
    cuts.dedup();
    let mut scenes = Vec::with_capacity(cuts.len() + 1);
    let mut last = 0;
    for cut in cuts {
        scenes.push((
            Timecode::from_frame(last, fps),
            Timecode::from_frame(cut, fps),
        ));
        last = cut;
    }
    scenes.push((
        Timecode::from_frame(last, fps),
        Timecode::from_frame(decoded.max(last), fps),
    ));
    Ok(scenes)
}

/// The decoded frame count of the first video input from ffmpeg's verbose
/// summary (`Input stream #0:0 (video): … ; N frames decoded;`).
fn frames_decoded(stderr: &str) -> Option<i64> {
    let line = stderr
        .lines()
        .find(|l| l.contains("Input stream #") && l.contains("(video):"))?;
    let end = line.find(" frames decoded")?;
    let digits = line[..end].rsplit(|c: char| !c.is_ascii_digit()).next()?;
    digits.parse().ok()
}

/// `_detect_video_scenes(media, path)`: nothing for videos under
/// `3 × 500` frames; keyframe detection, else the full decode with
/// `settings.video.scene_detection_frame_skip`.
pub fn detect_video_scenes(
    ffmpeg: &Path,
    path: &Path,
    media_duration: Option<f64>,
    frame_skip: i64,
) -> Result<Vec<TimecodePair>, VideoError> {
    detect_video_scenes_with(
        ffmpeg,
        path,
        probe_container(path),
        media_duration,
        frame_skip,
    )
}

fn detect_video_scenes_with(
    ffmpeg: &Path,
    path: &Path,
    info: ContainerInfo,
    media_duration: Option<f64>,
    frame_skip: i64,
) -> Result<Vec<TimecodePair>, VideoError> {
    let (total_frames, fps) = video_frame_info(info, media_duration);
    if total_frames != 0 && total_frames < SCENE_MIN_USEFUL_SCENES as i64 * SCENE_MIN_LEN_FRAMES {
        tracing::debug!(
            "Skipping scene detection for {} ({total_frames} frames is too short).",
            path.display()
        );
        return Ok(Vec::new());
    }
    let mut duration = media_duration.unwrap_or(0.0);
    if duration == 0.0 {
        duration = if fps > 0.0 {
            total_frames as f64 / fps
        } else {
            0.0
        };
    }
    if let Some(scenes) = detect_scenes_from_keyframes(ffmpeg, path, fps, duration) {
        return Ok(scenes);
    }
    tracing::debug!("Detecting scenes (full decode)...");
    let skip = u32::try_from(frame_skip.max(0)).unwrap_or(u32::MAX);
    detect_scenes_full_decode(ffmpeg, path, info.fps, skip)
}

/// `_limit_scene_results(scenes, duration_seconds)` with the defaults
/// `max_total=50, min_total=3, density_window_seconds=5`.
pub fn limit_scene_results(
    scenes: &[TimecodePair],
    duration_seconds: Option<f64>,
) -> Vec<TimecodePair> {
    if scenes.is_empty() {
        return Vec::new();
    }
    let mut duration = duration_seconds.unwrap_or(0.0);
    if duration_seconds.is_none() || duration <= 0.0 {
        duration = scenes.last().expect("non-empty").1.seconds();
    }
    let target = if duration <= 0.0 {
        LIMIT_MAX_TOTAL.min(scenes.len().max(LIMIT_MIN_TOTAL))
    } else {
        let by_density = (duration / LIMIT_DENSITY_WINDOW_SECONDS).ceil() as usize;
        LIMIT_MAX_TOTAL.min(LIMIT_MIN_TOTAL.max(by_density))
    };
    if scenes.len() <= target {
        return scenes.to_vec();
    }
    let step = (scenes.len() - 1) as f64 / (target.max(2) - 1) as f64;
    let mut selected: Vec<usize> = Vec::new();
    for i in 0..target {
        let idx = ((i as f64 * step).round_ties_even() as usize).min(scenes.len() - 1);
        if selected.last() != Some(&idx) {
            selected.push(idx);
        }
    }
    let mut limited: Vec<TimecodePair> = selected.iter().map(|&i| scenes[i]).collect();
    if limited.len() < LIMIT_MIN_TOTAL && scenes.len() >= LIMIT_MIN_TOTAL {
        limited = scenes[..scenes.len().min(LIMIT_MIN_TOTAL.max(limited.len()))].to_vec();
    }
    limited
}

// ---------------------------------------------------------------------------
// Frame extraction
// ---------------------------------------------------------------------------

/// What one batched grab writes per input.
#[derive(Clone, Copy)]
enum GrabFormat {
    /// `-q:v 2 -strict -1 -update 1 -y N.jpg` (`_extract_frames_batch`).
    Jpeg,
    /// Lossless RGB (`N.ppm`), for the phash frames.
    Ppm,
}

/// `_extract_frames_batch`: every `(key, seek)` becomes its own input with
/// input seeking (`-ss` before `-i`), all in one ffmpeg process; returns the
/// files that were written, keyed like the input.
fn grab_frames(
    ffmpeg: &Path,
    path: &Path,
    seeks: &[(usize, f64)],
    format: GrabFormat,
) -> HashMap<usize, Vec<u8>> {
    let mut out = HashMap::new();
    let tmp = match tempfile::Builder::new().prefix("omoide_frames_").tempdir() {
        Ok(t) => t,
        Err(e) => {
            tracing::warn!("ffmpeg batch frame extraction failed: {e}");
            return out;
        }
    };
    let mut args: Vec<OsString> = ["-hide_banner", "-loglevel", "error"]
        .map(OsString::from)
        .to_vec();
    for &(_, ts) in seeks {
        args.extend([
            "-ss".into(),
            py_float(ts).into(),
            "-i".into(),
            path.as_os_str().to_owned(),
        ]);
    }
    let mut outputs = Vec::with_capacity(seeks.len());
    for (input_no, &(key, _)) in seeks.iter().enumerate() {
        let ext = match format {
            GrabFormat::Jpeg => "jpg",
            GrabFormat::Ppm => "ppm",
        };
        let file = tmp.path().join(format!("{key}.{ext}"));
        args.extend([
            "-map".into(),
            format!("{input_no}:V:0?").into(),
            "-frames:v".into(),
            "1".into(),
        ]);
        match format {
            GrabFormat::Jpeg => args.extend(["-q:v", "2", "-strict", "-1"].map(OsString::from)),
            // 8-bit frames for 10-bit video too (F357).
            GrabFormat::Ppm => args.extend(["-pix_fmt", "rgb24"].map(OsString::from)),
        }
        args.extend([
            "-update".into(),
            "1".into(),
            "-y".into(),
            file.as_os_str().to_owned(),
        ]);
        outputs.push((key, file));
    }
    let timeout = Duration::from_secs(60 + 10 * seeks.len() as u64);
    match run_silent_bytes(ffmpeg, &args, timeout) {
        Ok(result) if !result.success() => tracing::debug!(
            "ffmpeg batch frame extraction exited with {}: {}",
            result.code(),
            lossy(result.stderr)
        ),
        Ok(_) => {}
        Err(e) => tracing::warn!("ffmpeg batch frame extraction failed: {e}"),
    }
    for (key, file) in outputs {
        if let Ok(data) = std::fs::read(&file) {
            out.insert(key, data);
        }
    }
    out
}

/// `_extract_frame_worker`'s ffmpeg call: one frame at `ts` as MJPEG on
/// stdout (no `-q:v`, so the encoder's default quality). Python sets no
/// timeout here; this uses the batch timeout for one frame.
pub fn grab_single_jpeg(ffmpeg: &Path, path: &Path, ts: f64) -> Option<RgbImage> {
    let args: Vec<OsString> = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-ss".into(),
        py_float(ts).into(),
        "-i".into(),
        path.as_os_str().to_owned(),
        "-frames:v".into(),
        "1".into(),
        "-f".into(),
        "image2pipe".into(),
        "-strict".into(),
        "-1".into(),
        "-vcodec".into(),
        "mjpeg".into(),
        "-".into(),
    ];
    match run_silent_bytes(ffmpeg, &args, Duration::from_secs(70)) {
        Ok(result) if result.success() && !result.stdout.is_empty() => {
            decode_jpeg_color(&result.stdout)
        }
        Ok(result) => {
            tracing::debug!(
                "ffmpeg returned no data for {ts:.2}s (code={}, stderr={})",
                result.code(),
                lossy(result.stderr)
            );
            None
        }
        Err(e) => {
            tracing::warn!("ffmpeg frame extraction failed at {ts:.2}s: {e}");
            None
        }
    }
}

/// `extract_scene_frame_and_thumbnail(media, start_time)` (a scene added
/// by hand): one frame at `start_time`, saved as
/// `<thumb_dir>/scenes/<n>/<media_id>_manual_<ms>.jpg`; returns the path
/// relative to `thumb_dir`, or `None` when the video or ffmpeg is missing
/// or no frame came back. Like `cv2.imwrite`, a failed write is only
/// logged.
pub fn extract_scene_frame_and_thumbnail(
    ffmpeg: Option<&Path>,
    thumb_dir: &Path,
    folder_size: u64,
    media_id: i64,
    video: &Path,
    start_time: f64,
) -> Option<String> {
    if !video.exists() {
        tracing::warn!("Video file missing: {}", video.display());
        return None;
    }
    let Some(ffmpeg) = ffmpeg else {
        tracing::error!("ffmpeg is required but could not be provisioned.");
        return None;
    };
    let base = thumb_dir.join("scenes");
    let folder = crate::thumbnails::get_thumb_folder(&base, folder_size).unwrap_or_else(|e| {
        tracing::warn!("Thumbnail folder {}: {e}", base.display());
        base.clone()
    });
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or_default();
    let file = folder.join(format!("{media_id}_manual_{millis}.jpg"));
    let Some(frame) = grab_single_jpeg(ffmpeg, video, start_time) else {
        tracing::warn!(
            "ffmpeg returned no data at {start_time:.2}s for {}",
            video.display()
        );
        return None;
    };
    let jpeg = scene_thumbnail_jpeg(&frame)?;
    if let Err(e) = std::fs::write(&file, jpeg) {
        tracing::warn!("Failed to write scene thumbnail {}: {e}", file.display());
    }
    Some(crate::thumbnails::relative_thumb_path(thumb_dir, &file))
}

/// The scene thumbnail of `_frame_result`: frames wider than 360 px are
/// shrunk to 360 × `int(h · 360 / w)` with INTER_AREA, then JPEG-encoded
/// like `cv2.imwrite` (quality 95, 4:2:0).
pub fn scene_thumbnail_jpeg(frame: &RgbImage) -> Option<Vec<u8>> {
    let (w, h) = frame.dimensions();
    let resized;
    let thumb = if w > SCENE_THUMB_WIDTH {
        let scale = f64::from(SCENE_THUMB_WIDTH) / f64::from(w);
        let th = ((f64::from(h) * scale) as u32).max(1);
        let out = resize_area(
            &Mat::from_rgb(frame),
            SCENE_THUMB_WIDTH as usize,
            th as usize,
        );
        resized = RgbImage::from_raw(SCENE_THUMB_WIDTH, th, out.data)?;
        &resized
    } else {
        frame
    };
    let mut c = Compressor::new().ok()?;
    c.set_quality(SCENE_THUMB_QUALITY).ok()?;
    c.set_subsamp(Subsamp::Sub2x2).ok()?;
    c.compress_to_vec(TjImage {
        pixels: thumb.as_raw().as_slice(),
        width: thumb.width() as usize,
        pitch: thumb.width() as usize * 3,
        height: thumb.height() as usize,
        format: PixelFormat::RGB,
    })
    .ok()
}

/// Runs `job` over `items` on at most `workers` threads, keeping order.
fn parallel_map<T: Sync, R: Send>(
    items: &[T],
    workers: usize,
    job: impl Fn(&T) -> R + Sync,
) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let results: Mutex<BTreeMap<usize, R>> = Mutex::new(BTreeMap::new());
    thread::scope(|s| {
        for _ in 0..workers.clamp(1, items.len().max(1)) {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(item) = items.get(i) else { break };
                    let r = job(item);
                    results.lock().expect("results lock").insert(i, r);
                }
            });
        }
    });
    results
        .into_inner()
        .expect("results lock")
        .into_values()
        .collect()
}

/// `_extract_frames_at(media, timestamps, duration)`: one frame and scene
/// thumbnail per timestamp, contiguous scenes (each ends where the next
/// starts; the last at `max(ts, duration)`). Batched over up to 4 ffmpeg
/// processes of ≤ 16 inputs, then frames the batches missed are retried one
/// by one. Thumbnails are saved in timestamp order (Python: batch frames in
/// order, retried frames as their threads finish).
pub fn extract_frames_at(
    ffmpeg: &Path,
    path: &Path,
    timestamps: &[f64],
    duration: f64,
    save_thumb: SaveThumb<'_>,
) -> Vec<VideoScene> {
    if timestamps.is_empty() {
        return Vec::new();
    }
    if !path.exists() {
        tracing::warn!("Video file missing: {}", path.display());
        return Vec::new();
    }
    let n = timestamps.len();
    let workers = FRAME_EXTRACT_MAX_PROCESSES.min(n);
    let chunk_size = FRAME_EXTRACT_CHUNK_SIZE.min(n.div_ceil(workers));
    let all: Vec<(usize, f64)> = timestamps.iter().copied().enumerate().collect();
    let chunks: Vec<&[(usize, f64)]> = all.chunks(chunk_size).collect();
    let batches = parallel_map(&chunks, workers, |chunk| {
        let mut files: Vec<(usize, Vec<u8>)> = grab_frames(ffmpeg, path, chunk, GrabFormat::Jpeg)
            .into_iter()
            .collect();
        files.sort_by_key(|(idx, _)| *idx);
        files
            .into_iter()
            .filter_map(|(idx, data)| Some((idx, decode_jpeg_color(&data)?)))
            .collect::<Vec<_>>()
    });

    let mut results: BTreeMap<usize, VideoScene> = BTreeMap::new();
    for (idx, frame) in batches.into_iter().flatten() {
        if let Some(scene) = frame_result(frame, idx, timestamps, duration, save_thumb) {
            results.insert(idx, scene);
        }
    }

    let missing: Vec<usize> = (0..n).filter(|i| !results.contains_key(i)).collect();
    if !missing.is_empty() {
        tracing::debug!(
            "Retrying {}/{} frames individually for {}",
            missing.len(),
            n,
            path.display()
        );
        let retried = parallel_map(&missing, 4, |&idx| {
            (idx, grab_single_jpeg(ffmpeg, path, timestamps[idx]))
        });
        for (idx, frame) in retried {
            if let Some(scene) =
                frame.and_then(|f| frame_result(f, idx, timestamps, duration, save_thumb))
            {
                results.insert(idx, scene);
            }
        }
    }
    results.into_values().collect()
}

/// `_frame_result`: thumbnail, processing-size frame and scene bounds.
fn frame_result(
    frame: RgbImage,
    idx: usize,
    timestamps: &[f64],
    duration: f64,
    save_thumb: SaveThumb<'_>,
) -> Option<VideoScene> {
    if frame.width() == 0 || frame.height() == 0 {
        return None;
    }
    let jpeg = scene_thumbnail_jpeg(&frame).unwrap_or_default();
    let thumbnail_path = save_thumb(idx, &jpeg);
    let ts = timestamps[idx];
    let next_ts = timestamps.get(idx + 1).copied().unwrap_or(ts.max(duration));
    Some(VideoScene {
        start_time: ts,
        end_time: ts.max(next_ts),
        thumbnail_path,
        frame: fit_processing_size(frame),
    })
}

/// `_split_by_scenes(media, scenes)`: one frame per scene start; the last
/// scene's end is the duration.
pub fn split_by_scenes(
    ffmpeg: &Path,
    path: &Path,
    scenes: &[TimecodePair],
    save_thumb: SaveThumb<'_>,
) -> Vec<VideoScene> {
    let Some(last) = scenes.last() else {
        return Vec::new();
    };
    let timestamps: Vec<f64> = scenes.iter().map(|(start, _)| start.seconds()).collect();
    extract_frames_at(ffmpeg, path, &timestamps, last.1.seconds(), save_thumb)
}

/// The sample points of `_split_by_frames`: `max_frames` steps of
/// `max(duration / max_frames, 2)` seconds before the end; `0, 1, 2, …` when
/// the duration is unknown. Fixed (F84): Python also appended the duration
/// itself when the last sample was more than a second before it, a seek that
/// never returns a frame and only cost two extra ffmpeg runs; the last scene
/// already ends at the duration.
pub fn frame_sample_timestamps(duration: f64, max_frames: i64) -> Vec<f64> {
    let max_frames = max_frames.max(1);
    if duration > 0.0 {
        let step = (duration / max_frames as f64).max(2.0);
        (0..max_frames)
            .map(|i| (i as f64 * step).max(0.0))
            .filter(|&t| t < duration)
            .collect()
    } else {
        (0..max_frames).map(|i| i as f64).collect()
    }
}

/// `_split_by_frames(media)`: evenly spaced frames; the duration comes from
/// the media row, else from ffprobe's `format.duration`.
pub fn split_by_frames(
    ffmpeg: &Path,
    path: &Path,
    media_duration: Option<f64>,
    max_frames: i64,
    save_thumb: SaveThumb<'_>,
) -> Vec<VideoScene> {
    tracing::info!("Splitting based on frames via ffmpeg");
    if !path.exists() {
        tracing::warn!("Video file missing: {}", path.display());
        return Vec::new();
    }
    let mut duration = media_duration.unwrap_or(0.0);
    if duration == 0.0
        && let Some(probe) = ffprobe_json(path, FFPROBE_TIMEOUT)
    {
        duration = match probe.pointer("/format/duration") {
            None => 0.0,
            Some(Value::String(s)) => s.trim().parse().unwrap_or(0.0),
            Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
            Some(_) => 0.0,
        };
    }
    let timestamps = frame_sample_timestamps(duration, max_frames);
    extract_frames_at(ffmpeg, path, &timestamps, duration, save_thumb)
}

/// `split_video(media, path)`: detected scenes (thinned by
/// [`limit_scene_results`]) when there are at least 3, else evenly spaced
/// frames.
pub fn split_video(
    ffmpeg: &Path,
    path: &Path,
    media_duration: Option<f64>,
    settings: &VideoSettings,
    save_thumb: SaveThumb<'_>,
) -> Result<Vec<VideoScene>, VideoError> {
    if settings.auto_scene_detection {
        let scenes = detect_video_scenes(
            ffmpeg,
            path,
            media_duration,
            settings.scene_detection_frame_skip,
        )?;
        let limited = limit_scene_results(&scenes, media_duration);
        if limited.len() >= SCENE_MIN_USEFUL_SCENES {
            if limited.len() < scenes.len() {
                tracing::debug!(
                    "Trimming scene list from {} to {} entries (duration≈{:.2}s)",
                    scenes.len(),
                    limited.len(),
                    media_duration.unwrap_or(0.0)
                );
            }
            return Ok(split_by_scenes(ffmpeg, path, &limited, save_thumb));
        }
    }
    Ok(split_by_frames(
        ffmpeg,
        path,
        media_duration,
        settings.max_frames_per_video,
        save_thumb,
    ))
}

// ---------------------------------------------------------------------------
// Video perceptual hash
// ---------------------------------------------------------------------------

/// The frame OpenCV returns after `cap.set(CAP_PROP_POS_MSEC, ts · 1000)`:
/// `trunc(ts · fps + 0.5)`.
fn opencv_seek_frame(ts: f64, fps: f64) -> i64 {
    (ts * fps + 0.5) as i64
}

/// `_generate_video_perceptual_hash(media)`: the per-bit majority of the
/// pHashes of up to 8 frames at [`phash::video_sample_timestamps`]; when no
/// seek yields a frame, the first frames in order. `None` when the file is
/// missing or unreadable.
pub fn video_perceptual_hash(
    ffmpeg: &Path,
    path: &Path,
    media_duration: Option<f64>,
) -> Option<String> {
    if !path.exists() {
        tracing::warn!("Video path does not exist for hashing: {}", path.display());
        return None;
    }
    let Some(probe) = ffprobe_json(path, FFPROBE_TIMEOUT) else {
        tracing::warn!("Could not open video for hashing: {}", path.display());
        return None;
    };
    let info = container_info(Some(&probe));
    let timestamps =
        phash::video_sample_timestamps(media_duration.unwrap_or(0.0), info.fps, info.frame_count);
    let hashes = video_sample_hashes(ffmpeg, path, info, &timestamps);
    let mut hashes: Vec<u64> = hashes.into_iter().flatten().collect();
    if hashes.is_empty() {
        let remaining = if info.frame_count > 0 {
            PHASH_TARGET_SAMPLES.min(info.frame_count)
        } else {
            PHASH_TARGET_SAMPLES
        };
        hashes = first_frames(ffmpeg, path, remaining)
            .iter()
            .map(hash_rgb)
            .collect();
    }
    phash::majority_hash(&hashes).map(phash::to_hex)
}

/// The hash of the frame each timestamp seeks to (`None` where OpenCV's
/// `read()` would fail), in timestamp order.
pub fn video_sample_hashes(
    ffmpeg: &Path,
    path: &Path,
    info: ContainerInfo,
    timestamps: &[f64],
) -> Vec<Option<u64>> {
    if timestamps.is_empty() {
        return Vec::new();
    }
    // Seek half a frame before the target frame's timestamp: ffmpeg's input
    // seeking drops frames that start before the seek point.
    let seeks: Vec<(usize, f64)> = timestamps
        .iter()
        .enumerate()
        .map(|(i, &ts)| {
            let frame = opencv_seek_frame(ts, info.fps);
            let seek = if info.fps > 0.0 {
                ((frame as f64 - 0.5) / info.fps).max(0.0)
            } else {
                0.0
            };
            (i, seek)
        })
        .collect();
    let files = grab_frames(ffmpeg, path, &seeks, GrabFormat::Ppm);
    (0..timestamps.len())
        .map(|i| {
            let data = files.get(&i)?;
            let rgb = read_ppm(&mut &data[..])?;
            Some(hash_rgb(&rgb))
        })
        .collect()
}

/// The first `count` frames in decode order (the sequential `cap.read()`
/// fallback).
fn first_frames(ffmpeg: &Path, path: &Path, count: i64) -> Vec<RgbImage> {
    let args: Vec<OsString> = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-i".into(),
        path.as_os_str().to_owned(),
        "-frames:v".into(),
        count.to_string().into(),
        "-f".into(),
        "image2pipe".into(),
        "-c:v".into(),
        "ppm".into(),
        "-pix_fmt".into(),
        "rgb24".into(),
        "-".into(),
    ];
    let Ok(result) = run_silent_bytes(ffmpeg, &args, Duration::from_secs(60)) else {
        return Vec::new();
    };
    let mut reader = &result.stdout[..];
    std::iter::from_fn(|| read_ppm(&mut reader)).collect()
}

/// `imagehash.phash(Image.fromarray(rgb))`.
fn hash_rgb(rgb: &RgbImage) -> u64 {
    phash::phash_gray(&phash::pillow_convert_l(&DynamicImage::ImageRgb8(
        rgb.clone(),
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tc(pairs: &[(i64, i64)]) -> Vec<TimecodePair> {
        pairs
            .iter()
            .map(|&(a, b)| (Timecode::from_frame(a, 30.0), Timecode::from_frame(b, 30.0)))
            .collect()
    }

    #[test]
    fn timecode_rounds_half_to_even() {
        assert_eq!(Timecode::from_seconds(0.05, 30.0).frame, 2); // 1.5 → 2
        assert_eq!(Timecode::from_seconds(2.5 / 30.0, 30.0).frame, 2); // 2.5 → 2
        assert_eq!(Timecode::from_seconds(39.933333, 30.0).frame, 1198);
    }

    #[test]
    fn container_info_follows_opencv() {
        let mp4 = json!({"format": {"duration": "80.0"}, "streams": [
            {"codec_type": "audio", "nb_frames": "3750"},
            {"codec_type": "video", "r_frame_rate": "30/1", "avg_frame_rate": "30/1", "nb_frames": "2400"}]});
        assert_eq!(
            container_info(Some(&mp4)),
            ContainerInfo {
                frame_count: 2400,
                fps: 30.0
            }
        );
        // mkv/webm: no nb_frames → floor(duration · fps + 0.5)
        let mkv = json!({"format": {"duration": "54.000000"}, "streams": [
            {"codec_type": "video", "r_frame_rate": "30/1", "avg_frame_rate": "30/1"}]});
        assert_eq!(
            container_info(Some(&mkv)),
            ContainerInfo {
                frame_count: 1620,
                fps: 30.0
            }
        );
        // av_guess_frame_rate prefers avg when r_frame_rate is implausible
        let odd = json!({"format": {"duration": "10"}, "streams": [
            {"codec_type": "video", "r_frame_rate": "90000/1", "avg_frame_rate": "25/1"}]});
        assert_eq!(container_info(Some(&odd)).fps, 25.0);
        assert_eq!(container_info(None), ContainerInfo::default());
        assert_eq!(
            video_frame_info(
                ContainerInfo {
                    frame_count: 0,
                    fps: 25.0
                },
                Some(10.5)
            ),
            (262, 25.0)
        );
    }

    #[test]
    fn histogram_correlation() {
        let a = luma_histogram((0..=255u8).cycle().take(14_400));
        assert!((compare_hist_correl(&a, &a) - 1.0).abs() < 1e-12);
        let dark = luma_histogram(std::iter::repeat_n(10u8, 14_400));
        let bright = luma_histogram(std::iter::repeat_n(200u8, 14_400));
        assert!(compare_hist_correl(&dark, &bright) < 0.0);
        assert_eq!(opencv_luma(255, 255, 255), 255);
        assert_eq!(opencv_luma(255, 0, 0), 76);
        assert_eq!(opencv_luma(0, 255, 0), 150);
        assert_eq!(opencv_luma(0, 0, 255), 29);
    }

    #[test]
    fn detector_measures_min_len_from_frame_zero() {
        let dark = luma_histogram(std::iter::repeat_n(10u8, 100));
        let bright = luma_histogram(std::iter::repeat_n(200u8, 100));
        let run = |step: usize, change_at: i64| {
            let mut d = HistogramDetector::new(500);
            let mut cuts = Vec::new();
            for f in (0..1500).step_by(step) {
                cuts.extend(d.process(f, if f < change_at { dark } else { bright }));
            }
            cuts
        };
        // F85 fixed: frame 0 is the reference, so a change at frame 501
        // (frame_skip 2: frames 0, 3, …) cuts there; PySceneDetect needed 504.
        assert_eq!(run(3, 501), vec![501]);
        assert_eq!(run(1, 500), vec![500]);
        // still too early
        assert_eq!(run(3, 498), Vec::<i64>::new());
    }

    #[test]
    fn showinfo_parsing() {
        let stderr = "[Parsed_showinfo_1 @ 0x1] n:   0 pts:      0 pts_time:0       duration:512\n\
                      [Parsed_showinfo_1 @ 0x1] n:   1 pts:  15360 pts_time:1.5     duration:512\n\
                      [Parsed_showinfo_1 @ 0x1] n:   2 pts:  -1 pts_time:-0.02 \n";
        assert_eq!(showinfo_pts_times(stderr), Some(vec![0.0, 1.5, -0.02]));
        assert_eq!(showinfo_pts_times("pts_time:1.2.3"), None);
        assert_eq!(median_diff(&[0.0, 1.0, 3.0, 4.0, 10.0]), 1.5);
        let verbose = "[in#0/mov] Input stream #0:0 (video): 1620 packets read (5317976 bytes); 1620 frames decoded; \n\
                       [in#0/mov] Input stream #0:1 (audio): 10 packets read (10 bytes); 9 frames decoded; ";
        assert_eq!(frames_decoded(verbose), Some(1620));
    }

    #[test]
    fn limit_scene_results_thins_evenly() {
        // 20 s → target max(3, ceil(20/5)) = 4 of 10 scenes: step 3
        let scenes = tc(&(0..10).map(|i| (i * 60, (i + 1) * 60)).collect::<Vec<_>>());
        let limited = limit_scene_results(&scenes, Some(20.0));
        assert_eq!(limited, vec![scenes[0], scenes[3], scenes[6], scenes[9]]);
        // duration unknown → from the last scene end (600 / 30 = 20 s)
        assert_eq!(limit_scene_results(&scenes, None), limited);
        assert_eq!(
            limit_scene_results(&scenes[..3], Some(1.0)),
            scenes[..3].to_vec()
        );
        // 60 scenes over 1000 s → capped at 50; round(i · 59/49) half-even
        let many = tc(&(0..60).map(|i| (i * 30, (i + 1) * 30)).collect::<Vec<_>>());
        let limited = limit_scene_results(&many, Some(1000.0));
        assert_eq!(limited.len(), 50);
        assert_eq!(limited.last(), many.last());
    }

    #[test]
    fn frame_sample_timestamps_like_python() {
        let ts = frame_sample_timestamps(80.0, 30);
        assert_eq!(ts.len(), 30);
        assert_eq!(ts[1], 80.0 / 30.0);
        assert_eq!(*ts.last().unwrap(), 29.0 * 80.0 / 30.0);
        // step floored at 2 s: 10 s → 0, 2, …, 8 (F84: no sample at 10)
        assert_eq!(
            frame_sample_timestamps(10.0, 30),
            vec![0.0, 2.0, 4.0, 6.0, 8.0]
        );
        assert_eq!(frame_sample_timestamps(54.0, 30).len(), 27);
        assert_eq!(frame_sample_timestamps(0.0, 3), vec![0.0, 1.0, 2.0]);
        assert_eq!(frame_sample_timestamps(0.0, 0), vec![0.0]);
    }

    #[test]
    fn ppm_round_trip_and_float_format() {
        let mut data = b"P6\n2 1\n255\n".to_vec();
        data.extend([1, 2, 3, 4, 5, 6]);
        data.extend(b"P6\n1 1\n255\n");
        data.extend([7, 8, 9]);
        let mut r = &data[..];
        let a = read_ppm(&mut r).unwrap();
        let b = read_ppm(&mut r).unwrap();
        assert_eq!(
            (a.dimensions(), a.as_raw().as_slice()),
            ((2, 1), &[1, 2, 3, 4, 5, 6][..])
        );
        assert_eq!(b.as_raw().as_slice(), &[7, 8, 9]);
        assert!(read_ppm(&mut r).is_none());
        assert_eq!(py_float(0.0), "0.0");
        assert_eq!(py_float(80.0), "80.0");
        assert_eq!(py_float(2.6666666666666665), "2.6666666666666665");
        assert_eq!(opencv_seek_frame(9.9958333, 30.0), 300);
        assert_eq!(opencv_seek_frame(0.0166, 30.0), 0);
        assert_eq!(opencv_seek_frame(0.05, 30.0), 2);
    }
}
