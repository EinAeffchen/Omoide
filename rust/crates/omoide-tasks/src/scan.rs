//! `app/tasks/scan.py` (the `scan` task) and `app/media_files.py::process_file`
//! (reading a new file into a media row).
//!
//! Walks the media directories, imports changed XMP sidecars of known
//! media, clears the missing flags of media found again, and adds new
//! files: metadata, pHash and thumbnail are prepared on a small thread
//! pool, database writes stay on the task thread.

use crate::concurrency::heavy_writer;
use crate::media_processing::{TaskError, is_task_cancelled};
use crate::processor::Context;
use crate::session::Session;
use crate::sidecars;
use crate::state::{clear_task_progress, record_task_failure, set_task_progress};
use chrono::{Local, NaiveDateTime, TimeZone};
use omoide_config::pypath::resolve_path_safe;
use omoide_db::repo::scan::{self as repo, NewMedia};
use omoide_db::repo::tasks::{self, status};
use omoide_media::decode::{DecodeError, open_image};
use omoide_media::exif::{parse_exif_datetime, parse_video_creation_time, read_image_exif_file};
use omoide_media::probe::ffprobe_json;
use omoide_media::thumbnails::{
    PreparedThumbnail, generate_thumbnail, prepare_photo_thumbnail_from, save_thumbnail_image,
};
use omoide_media::video::video_perceptual_hash;
use omoide_media::xmp;
use omoide_ml::phash::phash_image;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const THUMBNAIL_DIR_NAMES: [&str; 6] = [
    ".thumbs",
    ".thumbnails",
    "thumb",
    "thumbs",
    "thumbnail",
    "thumbnails",
];
const THUMBNAIL_NAME_TOKENS: [&str; 4] = ["thumb", "thumbs", "thumbnail", "thumbnails"];

const FFPROBE_TIMEOUT: Duration = Duration::from_secs(15);
const DISCOVERY_UPDATE_BATCH: usize = 200;
const DISCOVERY_UPDATE_INTERVAL: Duration = Duration::from_secs(2);
const CANCEL_CHECK_EVERY: Duration = Duration::from_secs(5);

/// `_PROCESS_WORKERS`: per-file work runs on 2–8 threads.
pub fn process_workers() -> usize {
    std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .clamp(2, 8)
}

/// Python's `str.isalpha()` for one character.
fn py_isalpha(c: char) -> bool {
    c.is_alphabetic() && !c.is_numeric()
}

/// `pathlib`'s `stem`: the name without its last suffix (a leading dot
/// doesn't start a suffix).
fn py_stem(name: &str) -> &str {
    match name.rfind('.') {
        Some(i) if i > 0 && i + 1 < name.len() => &name[..i],
        _ => name,
    }
}

/// `os.path.splitext(name)[1].lower()`: leading dots never start the
/// extension.
fn splitext_lower(name: &str) -> String {
    let Some(dot) = name.rfind('.') else {
        return String::new();
    };
    if name[..dot].bytes().all(|b| b == b'.') {
        return String::new();
    }
    name[dot..].to_lowercase()
}

/// `_looks_like_thumbnail`: a thumbnail folder on the way, or a name made
/// of or bordered by `thumb`/`thumbnail`.
pub fn looks_like_thumbnail(path: &Path) -> bool {
    let parts: Vec<String> = path
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
        .collect();
    if let Some((_, dirs)) = parts.split_last()
        && dirs
            .iter()
            .any(|p| THUMBNAIL_DIR_NAMES.contains(&p.as_str()))
    {
        return true;
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let stem = py_stem(&name).to_lowercase();
    if stem.is_empty() {
        return false;
    }
    if stem
        .split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit()))
        .any(|t| THUMBNAIL_NAME_TOKENS.contains(&t))
    {
        return true;
    }
    let chars: Vec<char> = stem.chars().collect();
    ["thumb", "thumbnail"].iter().any(|affix| {
        let n = affix.chars().count();
        let prefix = stem.starts_with(affix) && chars.get(n).is_none_or(|c| !py_isalpha(*c));
        let suffix =
            stem.ends_with(affix) && (chars.len() == n || !py_isalpha(chars[chars.len() - n - 1]));
        prefix || suffix
    })
}

/// `_scan_path_key`: `normcase(abspath(path))`.
pub fn scan_path_key(path: &str) -> String {
    xmp::path_key(Path::new(path))
}

fn secs_since_epoch(t: SystemTime) -> (i64, u32) {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => (d.as_secs() as i64, d.subsec_nanos()),
        Err(e) => {
            let d = e.duration();
            let (mut s, mut ns) = (-(d.as_secs() as i64), d.subsec_nanos());
            if ns > 0 {
                s -= 1;
                ns = 1_000_000_000 - ns;
            }
            (s, ns)
        }
    }
}

/// `st_mtime` as Python's float.
fn mtime_float(meta: &std::fs::Metadata) -> Option<f64> {
    let (s, ns) = secs_since_epoch(meta.modified().ok()?);
    Some(s as f64 + f64::from(ns) * 1e-9)
}

/// `st_ctime` (Windows: creation time; elsewhere: the inode change time)
/// as Python's float, `sec + nsec * 1e-9`.
fn ctime_float(meta: &std::fs::Metadata) -> Option<f64> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some(meta.ctime() as f64 + meta.ctime_nsec() as f64 * 1e-9)
    }
    #[cfg(not(unix))]
    {
        let (s, ns) = secs_since_epoch(meta.created().ok()?);
        Some(s as f64 + f64::from(ns) * 1e-9)
    }
}

/// `datetime.fromtimestamp(t)`: local wall clock, microseconds rounded
/// half to even like CPython's `_PyTime_DoubleToDenominator`.
pub fn py_fromtimestamp(t: f64) -> Option<NaiveDateTime> {
    let mut int = t.trunc();
    let mut us = ((t - int) * 1e6).round_ties_even();
    if us >= 1e6 {
        us -= 1e6;
        int += 1.0;
    } else if us < 0.0 {
        us += 1e6;
        int -= 1.0;
    }
    Local
        .timestamp_opt(int as i64, us as u32 * 1000)
        .earliest()
        .map(|d| d.naive_local())
}

/// `datetime.fromtimestamp(path.stat().st_ctime)`.
fn ctime_local(path: &Path) -> Result<NaiveDateTime, String> {
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    ctime_float(&meta)
        .and_then(py_fromtimestamp)
        .ok_or_else(|| format!("No creation time for {}", path.display()))
}

/// `_walk_candidates`: media files to import, in `os.walk` order (top
/// down, following links, hidden folders skipped). Files changed within the
/// settle time are left for the next scan.
pub fn walk_candidates(
    media_dirs: &[PathBuf],
    allowed_suffixes: &HashSet<String>,
    settled_before: f64,
    skip_thumbnails: bool,
    mut visit: impl FnMut(PathBuf),
) {
    fn walk(
        dir: &Path,
        allowed: &HashSet<String>,
        settled_before: f64,
        skip_thumbnails: bool,
        visit: &mut dyn FnMut(PathBuf),
    ) {
        let entries = match std::fs::read_dir(dir) {
            Ok(e) => e,
            Err(e) => {
                tracing::warn!("Scan walk error in {}: {e}", dir.display());
                return;
            }
        };
        let (mut dirs, mut files) = (Vec::new(), Vec::new());
        for entry in entries {
            let Ok(entry) = entry else {
                // os.walk stops listing the folder on an iteration error.
                break;
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            // `entry.is_dir()` follows links; errors count as not a folder.
            let is_dir = std::fs::metadata(entry.path()).is_ok_and(|m| m.is_dir());
            if is_dir {
                dirs.push(name);
            } else {
                files.push(name);
            }
        }
        for name in files {
            if !allowed.contains(&splitext_lower(&name)) {
                continue;
            }
            let candidate = dir.join(&name);
            if skip_thumbnails && looks_like_thumbnail(&candidate) {
                continue;
            }
            match std::fs::metadata(&candidate) {
                Ok(meta) => {
                    if mtime_float(&meta).is_some_and(|m| m > settled_before) {
                        tracing::debug!("Skipping {}: still being written.", candidate.display());
                        continue;
                    }
                }
                Err(e) => {
                    tracing::warn!("Skipping {}: unable to stat: {e}", candidate.display());
                    continue;
                }
            }
            visit(candidate);
        }
        for name in dirs.iter().filter(|d| !d.starts_with('.')) {
            walk(
                &dir.join(name),
                allowed,
                settled_before,
                skip_thumbnails,
                visit,
            );
        }
    }
    for dir in media_dirs {
        walk(
            dir,
            allowed_suffixes,
            settled_before,
            skip_thumbnails,
            &mut visit,
        );
    }
}

/// A file read by [`process_file`]: the row to insert and, for photos, the
/// prepared thumbnail.
#[derive(Debug)]
pub struct ProcessedFile {
    pub media: NewMedia,
    pub thumb: Option<PreparedThumbnail>,
}

/// `float(probe["format"].get("duration", 0))`, 0.0 when it doesn't parse.
fn probe_duration(probe: &Value) -> f64 {
    match probe.get("format").and_then(|f| f.get("duration")) {
        None => 0.0,
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0.0),
        Some(_) => 0.0,
    }
}

/// `int(stream.get(key) or 0) or None`.
/// The display rotation of a video stream in degrees: the display matrix
/// side data, else the legacy `rotate` tag (ffmpeg autorotates by both).
fn probe_rotation(stream: &Value) -> i64 {
    let side = stream
        .get("side_data_list")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .find_map(|d| d.get("rotation").and_then(Value::as_f64));
    let tag = || {
        stream
            .get("tags")
            .and_then(|t| t.get("rotate"))
            .and_then(Value::as_str)
            .and_then(|r| r.trim().parse::<f64>().ok())
    };
    side.or_else(tag).map_or(0, |r| r.round() as i64)
}

/// `(width, height)` as displayed: swapped for a quarter turn (F358). Python
/// stored the coded size, so portrait phone videos and EXIF-rotated photos
/// counted as landscape in the orientation filter.
fn displayed_size(
    width: Option<i64>,
    height: Option<i64>,
    quarter_turn: bool,
) -> (Option<i64>, Option<i64>) {
    if quarter_turn {
        (height, width)
    } else {
        (width, height)
    }
}

fn probe_dimension(stream: &Value, key: &str) -> Option<i64> {
    let v = match stream.get(key)? {
        Value::Number(n) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|f| f.trunc() as i64))?,
        Value::String(s) => s.trim().parse().ok()?,
        _ => return None,
    };
    (v != 0).then_some(v)
}

/// The EXIF taken date of a photo file (`_exif_taken_date` without the
/// fallback). RAW files are read from the RAW container (F99).
fn exif_taken_date(path: &Path) -> Option<NaiveDateTime> {
    let text = read_image_exif_file(path)?.datetime_text()?;
    let parsed = parse_exif_datetime(&text);
    if parsed.is_none() {
        tracing::debug!("Received invalid time for {}: {text}", path.display());
    }
    parsed
}

/// `process_file(filepath)`: reads metadata into a media row. Photos are
/// decoded once for size, pHash and thumbnail; videos are probed with
/// ffprobe and hashed from sampled frames. `Err` carries the failure
/// reason recorded for the task.
pub fn process_file(ctx: &Context, path: &Path) -> Result<ProcessedFile, String> {
    let size = match std::fs::metadata(path) {
        Ok(m) => m.len() as i64,
        Err(e) => {
            tracing::warn!("Could not stat {}: {e}", path.display());
            return Err(format!("Unable to read file information: {e}"));
        }
    };
    let (mut duration, mut width, mut height) = (None, None, None);
    let (mut phash, mut taken_at, mut thumb) = (None, None, None);
    if ctx.is_video_path(path) {
        match ffprobe_json(path, FFPROBE_TIMEOUT) {
            Some(probe) => {
                duration = Some(probe_duration(&probe));
                let video = probe
                    .get("streams")
                    .and_then(Value::as_array)
                    .and_then(|s| {
                        s.iter()
                            .find(|s| s.get("codec_type").and_then(Value::as_str) == Some("video"))
                    });
                if let Some(stream) = video {
                    (width, height) = displayed_size(
                        probe_dimension(stream, "width"),
                        probe_dimension(stream, "height"),
                        probe_rotation(stream).rem_euclid(180) == 90,
                    );
                }
                let creation = probe
                    .get("format")
                    .and_then(|f| f.get("tags"))
                    .and_then(|t| t.get("creation_time"));
                let creation = match creation {
                    Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
                    Some(Value::Number(n)) => Some(n.to_string()),
                    _ => None,
                };
                if let Some(c) = creation {
                    taken_at = parse_video_creation_time(&c);
                }
            }
            None => {
                tracing::warn!("Skipping video probe metadata for {}", path.display());
                duration = Some(0.0);
            }
        }
    } else {
        match open_image(path) {
            Ok(opened) => {
                let (w, h) = opened.size();
                // Orientations 5–8 transpose, as the thumbnail does.
                let quarter_turn =
                    ctx.settings.scan.auto_rotate && (5..=8).contains(&opened.orientation());
                (width, height) =
                    displayed_size(Some(i64::from(w)), Some(i64::from(h)), quarter_turn);
                taken_at = Some(match exif_taken_date(path) {
                    Some(t) => t,
                    None => ctime_local(path)?,
                });
                let decoded = match opened.decode() {
                    Ok(img) => {
                        phash = Some(phash_image(&img));
                        Some(img)
                    }
                    Err(e) => {
                        tracing::warn!(
                            "Failed to generate perceptual hash for {}: {e}",
                            path.display()
                        );
                        None
                    }
                };
                match prepare_photo_thumbnail_from(&opened, decoded, ctx.settings.scan.auto_rotate)
                {
                    Ok(t) => thumb = Some(t),
                    Err(e) => {
                        tracing::warn!("Image {} could not be opened: {e}", path.display());
                    }
                }
            }
            Err(DecodeError::Unidentified(_)) => {
                tracing::warn!("Skipping {}, not an image!", path.display());
            }
            Err(e) => {
                tracing::warn!("Image {} could not be opened: {e}", path.display());
            }
        }
    }
    let created_at = match taken_at {
        Some(t) => t,
        None => ctime_local(path)?,
    };
    if let Some(d) = duration {
        phash = ctx
            .ffmpeg
            .as_deref()
            .and_then(|ffmpeg| video_perceptual_hash(ffmpeg, path, Some(d)));
    }
    Ok(ProcessedFile {
        media: NewMedia {
            path: path.to_string_lossy().into_owned(),
            filename: path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            size,
            duration,
            width,
            height,
            created_at,
            phash,
        },
        thumb,
    })
}

/// `ThreadPoolExecutor.map`: `f` over `items` on up to `workers` threads,
/// results in input order.
pub fn par_map<T: Sync, R: Send>(
    workers: usize,
    items: &[T],
    f: impl Fn(&T) -> R + Sync,
) -> Vec<R> {
    let slots: Vec<Mutex<Option<R>>> = items.iter().map(|_| Mutex::new(None)).collect();
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..workers.min(items.len()) {
            scope.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(item) = items.get(i) else { break };
                    let r = f(item);
                    *slots[i].lock().unwrap_or_else(|e| e.into_inner()) = Some(r);
                }
            });
        }
    });
    slots
        .into_iter()
        .map(|s| {
            s.into_inner()
                .unwrap_or_else(|e| e.into_inner())
                .expect("worker result")
        })
        .collect()
}

/// `create_thumbnail`: saves the prepared photo thumbnail, else runs the
/// full pipeline (ffmpeg for videos, a new decode for photos).
fn create_thumbnail(
    ctx: &Context,
    media_id: i64,
    path: &Path,
    thumb: Option<&PreparedThumbnail>,
) -> Result<String, String> {
    let thumb_dir = ctx.thumb_dir();
    let folder_size = ctx.settings.general.thumb_dir_folder_size.max(1) as u64;
    if let Some(t) = thumb
        && let Ok(rel) = save_thumbnail_image(&thumb_dir, folder_size, media_id, t)
    {
        return Ok(rel);
    }
    let ffmpeg = ctx.ffmpeg.as_deref().unwrap_or(Path::new("ffmpeg"));
    generate_thumbnail(
        ffmpeg,
        &thumb_dir,
        folder_size,
        media_id,
        path,
        ctx.is_video_path(path),
        ctx.settings.scan.auto_rotate,
    )
}

fn run_db<T>(
    s: &mut Session,
    f: impl for<'c> FnOnce(&'c mut sqlx::SqliteConnection) -> crate::session::DbFuture<'c, T>,
) -> Result<T, TaskError> {
    Ok(s.run(f)?)
}

/// The known media of the scanned folders, with the sidecars of changed
/// ones imported (`run_scan`'s first pass).
struct Known {
    paths: HashSet<String>,
    missing: HashMap<String, i64>,
}

fn sidecar_unchanged(path: &str, state: Option<&str>) -> Result<bool, std::io::Error> {
    let sidecar = xmp::sidecar_path(Path::new(path));
    let state = sidecars::parse_state(state).unwrap_or_default();
    let stamp = match xmp::mtime_ns(&sidecar) {
        Ok(stamp) => stamp,
        Err(xmp::XmpError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(!state.contains_key("stamp"));
        }
        Err(xmp::XmpError::Io(error)) => return Err(error),
        Err(error) => return Err(std::io::Error::other(error.to_string())),
    };
    Ok(
        state.get("stamp").and_then(Value::as_str) == Some(stamp.as_str())
            && state.get("path").and_then(Value::as_str) == Some(&*sidecar.to_string_lossy()),
    )
}

fn load_known(s: &mut Session, ctx: &Context, media_dirs: &[PathBuf]) -> Result<Known, TaskError> {
    let mut known = Known {
        paths: HashSet::new(),
        missing: HashMap::new(),
    };
    for dir in media_dirs {
        let lo = resolve_path_safe(dir).to_string_lossy().into_owned();
        let hi = format!("{lo}\u{ffff}");
        let rows = run_db(s, move |c| {
            Box::pin(async move { repo::known_in_range(c, &lo, &hi).await })
        })?;
        for row in rows {
            let key = scan_path_key(&row.path);
            known.paths.insert(key.clone());
            if row.missing {
                known.missing.insert(key, row.id);
            }
            if !ctx.settings.general.write_xmp_sidecars {
                match sidecar_unchanged(&row.path, row.xmp_state.as_deref()) {
                    Ok(true) => continue,
                    Ok(false) => {}
                    Err(e) => {
                        tracing::warn!("Cannot stat XMP for {}: {e}", row.path);
                        continue;
                    }
                }
            }
            let import_ok = match sidecars::import_sidecar(s, row.id) {
                Ok(_) => true,
                Err(e) => {
                    tracing::warn!("Cannot import XMP for {}: {e}", row.path);
                    false
                }
            };
            if import_ok
                && Path::new(&row.path).is_file()
                && let Err(e) = sidecars::sync_scanned_sidecar(ctx, s, row.id)
            {
                tracing::warn!("Cannot export XMP for {}: {e}", row.path);
            }
        }
    }
    Ok(known)
}

fn finish(
    s: &mut Session,
    task_id: &str,
    st: &'static str,
    processed: Option<i64>,
) -> Result<(), TaskError> {
    let id = task_id.to_string();
    run_db(s, move |c| {
        Box::pin(async move {
            if let Some(p) = processed {
                sqlx::query("UPDATE processingtask SET processed = ? WHERE id = ?")
                    .bind(p)
                    .bind(&id)
                    .execute(&mut *c)
                    .await?;
            }
            tasks::finish(c, &id, st).await
        })
    })
}

fn link_derivatives(s: &mut Session) -> Result<(), TaskError> {
    sidecars::link_derivatives(s).map_err(|e| match e {
        sidecars::SidecarError::Db(e) => TaskError::Db(e),
        sidecars::SidecarError::Xmp(m) => TaskError::Db(sqlx::Error::Protocol(m)),
    })
}

/// `run_scan(task_id)`. A database error is returned (the caller marks
/// the task failed, like `_run_task_guarded`).
pub fn run_scan(s: &mut Session, ctx: &Context, task_id: &str) -> Result<(), TaskError> {
    let media_dirs: Vec<PathBuf> = ctx
        .settings
        .general
        .resolved_media_dirs()
        .into_iter()
        .map(|(base, _)| base)
        .collect();
    let scan = &ctx.settings.scan;
    let allowed: HashSet<String> = scan
        .video_suffixes
        .iter()
        .chain(&scan.image_suffixes)
        .cloned()
        .collect();

    let id = task_id.to_string();
    if !run_db(s, move |c| {
        Box::pin(async move { tasks::start(c, &id, true).await })
    })? {
        return Ok(());
    }
    set_task_progress(task_id, None, Some("indexing"));

    let Known {
        paths: mut existing,
        mut missing,
    } = load_known(s, ctx, &media_dirs)?;

    let settled_before = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
        - scan.file_settle_seconds as f64;
    let mut new_files: Vec<PathBuf> = Vec::new();
    let mut recovered: Vec<i64> = Vec::new();
    let mut since_update = 0;
    let mut next_total_update = Instant::now() + DISCOVERY_UPDATE_INTERVAL;
    let mut walk_error: Option<TaskError> = None;
    walk_candidates(
        &media_dirs,
        &allowed,
        settled_before,
        scan.skip_thumbnails_on_scan,
        |path| {
            let key = scan_path_key(&path.to_string_lossy());
            if let Some(id) = missing.remove(&key)
                && !recovered.contains(&id)
            {
                recovered.push(id);
            }
            if !existing.insert(key) {
                return;
            }
            new_files.push(path);
            since_update += 1;
            if walk_error.is_none()
                && (since_update >= DISCOVERY_UPDATE_BATCH || Instant::now() >= next_total_update)
            {
                let (id, total) = (task_id.to_string(), new_files.len() as i64);
                if let Err(e) = run_db(s, move |c| {
                    Box::pin(async move { tasks::set_total(c, &id, total).await })
                }) {
                    walk_error = Some(e);
                }
                since_update = 0;
                next_total_update = Instant::now() + DISCOVERY_UPDATE_INTERVAL;
            }
        },
    );
    if let Some(e) = walk_error {
        return Err(e);
    }
    let total = new_files.len() as i64;
    let id = task_id.to_string();
    run_db(s, move |c| {
        Box::pin(async move {
            repo::clear_missing(&mut *c, &recovered).await?;
            tasks::set_total(c, &id, total).await
        })
    })?;
    tracing::info!("Found {total} new files!");

    if new_files.is_empty() {
        link_derivatives(s)?;
        finish(s, task_id, status::COMPLETED, None)?;
        clear_task_progress(task_id);
        tracing::info!("No new files to process. Scan finished.");
        return Ok(());
    }

    // F113: Python goes on without the lock when cancelled while waiting.
    let lock = heavy_writer("scan", || is_task_cancelled(s, task_id));
    let mut processed = 0_i64;
    if lock.is_some() {
        set_task_progress(task_id, None, Some("processing"));
        let workers = process_workers();
        let mut next_cancel_check = Instant::now() + CANCEL_CHECK_EVERY;
        for batch in new_files.chunks(workers * 4) {
            if Instant::now() >= next_cancel_check {
                next_cancel_check = Instant::now() + CANCEL_CHECK_EVERY;
                if is_task_cancelled(s, task_id) {
                    tracing::info!("Scan cancelled by user.");
                    break;
                }
            }
            let results = par_map(workers, batch, |path| {
                tracing::debug!("Parsing: {}", path.display());
                set_task_progress(task_id, Some(&path.to_string_lossy()), Some("processing"));
                process_file(ctx, path)
            });
            let mut pending: Vec<(i64, PathBuf, Option<PreparedThumbnail>)> = Vec::new();
            for (path, result) in batch.iter().zip(results) {
                let file = match result {
                    Ok(f) => f,
                    Err(reason) => {
                        let reason = if reason.is_empty() {
                            "Failed to extract media metadata.".to_string()
                        } else {
                            reason
                        };
                        tracing::warn!(
                            "Skipping {} due to processing error: {reason}",
                            path.display()
                        );
                        record_task_failure(task_id, &path.to_string_lossy(), &reason);
                        continue;
                    }
                };
                let row = file.media;
                let Some(media_id) = run_db(s, move |c| {
                    Box::pin(async move { repo::insert_media(c, &row).await })
                })?
                else {
                    continue;
                };
                if let Err(e) = sidecars::import_sidecar(s, media_id) {
                    tracing::warn!("Cannot import XMP for {}: {e}", path.display());
                }
                pending.push((media_id, path.clone(), file.thumb));
            }
            let thumbs = par_map(workers, &pending, |(id, path, thumb)| {
                create_thumbnail(ctx, *id, path, thumb.as_ref())
            });
            for ((media_id, path, _), result) in pending.iter().zip(thumbs) {
                let media_id = *media_id;
                match result {
                    Ok(rel) => {
                        run_db(s, move |c| {
                            Box::pin(async move { repo::set_thumbnail(c, media_id, &rel).await })
                        })?;
                        processed += 1;
                    }
                    Err(reason) => {
                        let reason = if reason.is_empty() {
                            "Failed to generate thumbnail.".to_string()
                        } else {
                            reason
                        };
                        let shown = path.to_string_lossy().into_owned();
                        tracing::warn!("Thumbnail generation failed for {shown}: {reason}");
                        record_task_failure(task_id, &shown, &reason);
                        run_db(s, move |c| {
                            Box::pin(async move {
                                repo::set_processing_error(c, media_id, &reason).await
                            })
                        })?;
                    }
                }
            }
            let id = task_id.to_string();
            run_db(s, move |c| {
                Box::pin(async move { tasks::set_counts(c, &id, total, processed).await })
            })?;
        }
    }
    link_derivatives(s)?;
    let cancelled = lock.is_none() || is_task_cancelled(s, task_id);
    drop(lock);
    let st = if cancelled {
        status::CANCELLED
    } else {
        status::COMPLETED
    };
    finish(s, task_id, st, Some(processed))?;
    set_task_progress(task_id, None, Some("finalizing"));
    clear_task_progress(task_id);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// F358: quarter turns from the display matrix or the legacy tag swap
    /// the stored size; half turns and unrotated streams keep it.
    #[test]
    fn rotated_video_size_is_displayed_size() {
        let cases = [
            (
                serde_json::json!({"side_data_list": [{"side_data_type": "Display Matrix", "rotation": -90}]}),
                true,
            ),
            (
                serde_json::json!({"side_data_list": [{"rotation": 90}]}),
                true,
            ),
            (
                serde_json::json!({"side_data_list": [{"rotation": -180}]}),
                false,
            ),
            (serde_json::json!({"tags": {"rotate": "270"}}), true),
            (serde_json::json!({"tags": {"rotate": "180"}}), false),
            (
                serde_json::json!({"side_data_list": [{"side_data_type": "DOVI configuration record"}]}),
                false,
            ),
            (serde_json::json!({}), false),
        ];
        for (stream, quarter) in cases {
            assert_eq!(
                probe_rotation(&stream).rem_euclid(180) == 90,
                quarter,
                "{stream}"
            );
            let want = if quarter {
                (Some(1080), Some(1920))
            } else {
                (Some(1920), Some(1080))
            };
            assert_eq!(displayed_size(Some(1920), Some(1080), quarter), want);
        }
    }

    #[test]
    fn thumbnail_names() {
        for (path, want) in [
            ("/m/.thumbs/a.jpg", true),
            ("/m/Thumbnails/a.jpg", true),
            ("/m/a/thumb.jpg", true),
            ("/m/a/IMG_1_thumb.jpg", true),
            ("/m/a/thumbnail-2.jpg", true),
            ("/m/a/thumb2.jpg", true),
            ("/m/a/thumbnailer.jpg", false),
            ("/m/a/athumb.jpg", false),
            ("/m/a/x-thumbs-y.jpg", true),
            ("/m/a/thumbsup.jpg", false),
            ("/m/a/photo.jpg", false),
            ("/m/thumb.d/a.jpg", false),
        ] {
            assert_eq!(looks_like_thumbnail(Path::new(path)), want, "{path}");
        }
    }

    #[test]
    fn splitext_and_stem() {
        assert_eq!(splitext_lower("a.JPG"), ".jpg");
        assert_eq!(splitext_lower(".jpg"), "");
        assert_eq!(splitext_lower("..jpg"), "");
        assert_eq!(splitext_lower("a.b.Mp4"), ".mp4");
        assert_eq!(py_stem("a.b.jpg"), "a.b");
        assert_eq!(py_stem(".hidden"), ".hidden");
    }

    #[test]
    fn fromtimestamp_rounds_half_even() {
        let a = py_fromtimestamp(1_700_000_000.000_000_5).unwrap();
        let b = py_fromtimestamp(1_700_000_000.0).unwrap();
        assert!((a - b).num_microseconds().unwrap() <= 1);
        let c = py_fromtimestamp(1_700_000_000.999_999_9).unwrap();
        assert_eq!((c - b).num_seconds(), 1);
    }

    #[test]
    fn workers_window() {
        let w = process_workers();
        assert!((2..=8).contains(&w));
        assert_eq!(
            par_map(3, &[1, 2, 3, 4, 5], |x| x * 2),
            vec![2, 4, 6, 8, 10]
        );
    }
}
