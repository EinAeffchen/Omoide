//! `app/tasks/media_processing.py`: the `process_media` task (batches of
//! pending media through all active processors), `run_processor/{name}`
//! and `run_processors_for_media`.
//!
//! Every function runs synchronously on a blocking thread (see
//! [`Session`]), like Python's background tasks.

use crate::concurrency::heavy_writer;
use crate::processor::{Context, MediaProcessor, Scenes, VideoFrame};
use crate::registry::{PROCESSOR_NAMES, Registry};
use crate::session::Session;
use crate::state::{clear_task_progress, set_task_progress};
use omoide_db::repo::media::{self, MediaRow};
use omoide_db::repo::tasks::{self, status};
use omoide_db::repo::{processor_runs, scenes as scene_repo, utc_now};
use omoide_media::decode::DecodeError;
use omoide_media::frames::{PhotoScene, load_photo_scene};
use omoide_media::thumbnails::save_scene_thumbnail;
use omoide_media::video::{self, VideoScene};
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;

/// Media decoded / frame-extracted on background threads ahead of the item
/// running through the processors.
const PREFETCH_AHEAD: usize = 2;
/// `run_single_processor` and `run_processors_for_media` page size.
const SINGLE_BATCH: i64 = 100;

#[derive(Debug, thiserror::Error)]
pub enum TaskError {
    #[error("database: {0}")]
    Db(#[from] sqlx::Error),
    #[error("processor '{name}' could not load: {message}")]
    Load { name: &'static str, message: String },
    /// A step failed with an error Python raises (e.g. an invalid
    /// clustering setting).
    #[error("{0}")]
    Failed(String),
}

/// `_is_task_cancelled`: reads the task on a fresh connection (the API
/// commits the cancel); errors count as not cancelled.
pub fn is_task_cancelled(s: &Session, task_id: &str) -> bool {
    let id = task_id.to_string();
    s.fresh(move |c| Box::pin(async move { tasks::status(c, &id).await }))
        .ok()
        .flatten()
        .is_some_and(|st| st == status::CANCELLED)
}

/// `_media_processing_conditions`: the pending flags of the active
/// processors, joined with OR by the queries.
pub fn processing_conditions(procs: &[Box<dyn MediaProcessor>]) -> Vec<&'static str> {
    let active = |name: &str| procs.iter().any(|p| p.active() && p.name() == name);
    let mut out = Vec::new();
    if ["faces", "embedding_extractor", "auto_tagger"]
        .iter()
        .any(|n| active(n))
    {
        out.push("media.extracted_scenes IS 0");
    }
    for (name, cond) in [
        ("faces", "media.faces_extracted IS 0"),
        ("auto_tagger", "media.ran_auto_tagging IS 0"),
    ] {
        if active(name) {
            out.push(cond);
        }
    }
    out.extend(
        procs
            .iter()
            .filter(|p| p.name() == "embedding_extractor" && p.active())
            .filter_map(|p| p.pending_condition()),
    );
    if active("blur") {
        out.push("media.laplacian_score IS NULL");
    }
    out
}

fn needs_scene_extraction(ctx: &Context, m: &MediaRow) -> bool {
    !(m.extracted_scenes && !ctx.is_image_path(Path::new(&m.path)))
}

/// What `_load_scenes` produced (no database state yet).
enum Loaded {
    Photo(Box<PhotoScene>),
    Video(Vec<VideoScene>),
}

/// The exceptions `_get_or_extract_scenes` tells apart.
#[derive(Debug)]
enum LoadError {
    /// `FileNotFoundError`: the record is deleted.
    NotFound,
    /// Pillow's `UnidentifiedImageError`.
    Unidentified,
    /// Anything else: `(exception type name, str(exc))`.
    Other(&'static str, String),
}

fn decode_error(e: DecodeError) -> LoadError {
    match e {
        DecodeError::Io { source, path } => match source.kind() {
            std::io::ErrorKind::NotFound => LoadError::NotFound,
            std::io::ErrorKind::PermissionDenied => LoadError::Other(
                "PermissionError",
                format!("[Errno 13] Permission denied: '{}'", path.display()),
            ),
            _ => LoadError::Other("OSError", source.to_string()),
        },
        DecodeError::Unidentified(_) => LoadError::Unidentified,
        DecodeError::Decode { message, .. } => LoadError::Other("OSError", message),
    }
}

/// `_media_snapshot`: what a prefetch thread needs.
#[derive(Debug, Clone)]
struct Snapshot {
    id: i64,
    path: PathBuf,
    duration: Option<f64>,
}

fn snapshot(m: &MediaRow) -> Snapshot {
    Snapshot {
        id: m.id,
        path: PathBuf::from(&m.path),
        duration: m.duration,
    }
}

/// `_load_scenes`: decode a photo or extract a video's frames.
fn load_scenes(ctx: &Context, m: &Snapshot) -> Result<Loaded, LoadError> {
    if ctx.is_image_path(&m.path) {
        return load_photo_scene(&m.path)
            .map(|p| Loaded::Photo(Box::new(p)))
            .map_err(decode_error);
    }
    let Some(ffmpeg) = ctx.ffmpeg.as_deref() else {
        return Err(LoadError::Other(
            "RuntimeError",
            "ffmpeg is not available".into(),
        ));
    };
    let v = &ctx.settings.video;
    let settings = video::VideoSettings {
        auto_scene_detection: v.auto_scene_detection,
        max_frames_per_video: v.max_frames_per_video,
        scene_detection_frame_skip: v.scene_detection_frame_skip,
    };
    let thumb_dir = ctx.thumb_dir();
    let folder_size = u64::try_from(ctx.settings.general.thumb_dir_folder_size).unwrap_or(1000);
    let id = m.id;
    let save =
        move |idx: usize, jpeg: &[u8]| save_scene_thumbnail(&thumb_dir, folder_size, id, idx, jpeg);
    video::split_video(ffmpeg, &m.path, m.duration, &settings, &save)
        .map(Loaded::Video)
        .map_err(|e| match e {
            video::VideoError::Open { reason, .. } => LoadError::Other("VideoOpenFailure", reason),
        })
}

type Prefetch = JoinHandle<Result<Loaded, LoadError>>;

fn spawn_prefetch(ctx: &Context, m: &MediaRow) -> Prefetch {
    let ctx = ctx.clone();
    let snap = snapshot(m);
    std::thread::Builder::new()
        .name("media-prefetch".into())
        .spawn(move || load_scenes(&ctx, &snap))
        .expect("spawn prefetch thread")
}

/// `_get_or_extract_scenes`: the scenes of `media` (stored scenes for an
/// extracted video), recording why a file can't be read. Deleted media
/// return `None`.
fn get_or_extract_scenes(
    ctx: &Context,
    m: &mut MediaRow,
    s: &mut Session,
    prefetched: Option<Prefetch>,
) -> Result<Option<Scenes>, TaskError> {
    let id = m.id;
    if !needs_scene_extraction(ctx, m) {
        let rows = s.run(|c| Box::pin(scene_repo::for_media(c, id)))?;
        return Ok(Some(Scenes::Stored(rows)));
    }
    let loaded = match prefetched {
        Some(handle) => handle.join().unwrap_or_else(|_| {
            Err(LoadError::Other(
                "RuntimeError",
                "scene loading panicked".into(),
            ))
        }),
        None => load_scenes(ctx, &snapshot(m)),
    };
    let loaded = match loaded {
        Ok(l) => l,
        Err(LoadError::NotFound) => {
            tracing::warn!("File not found: {}. Deleting record.", m.path);
            delete_record(ctx, s, id)?;
            return Ok(None);
        }
        Err(LoadError::Unidentified) => {
            if m.extracted_scenes {
                tracing::warn!(
                    "Transient PIL error re-opening previously-processed image {}; skipping without marking broken.",
                    m.path
                );
                return Ok(Some(Scenes::Empty));
            }
            tracing::warn!("Skipping broken image file: {}.", m.path);
            m.extracted_scenes = true;
            m.processing_error =
                Some("Unrecognized image format: PIL could not identify this file.".into());
            s.save_media(m)?;
            return Ok(Some(Scenes::Empty));
        }
        Err(LoadError::Other(kind, message)) => {
            if m.extracted_scenes {
                tracing::warn!(
                    "Transient error re-opening previously-processed image {}; skipping without marking broken. {kind}: {message}",
                    m.path
                );
                return Ok(Some(Scenes::Empty));
            }
            tracing::error!("Failed to extract frames for {}. {kind}: {message}", m.path);
            m.extracted_scenes = true;
            let text = format!("Failed to extract frames: {kind}: {message}");
            m.processing_error = Some(text.chars().take(500).collect());
            s.save_media(m)?;
            return Ok(Some(Scenes::Empty));
        }
    };
    m.extracted_scenes = true;
    match loaded {
        Loaded::Photo(photo) => {
            s.save_media(m)?;
            Ok(Some(Scenes::Photo(photo)))
        }
        Loaded::Video(frames) => {
            // The scenes and the flag are stored together, so a crash can't
            // leave scenes of a media that will be extracted again.
            let row = m.clone();
            let specs: Vec<(f64, f64, String)> = frames
                .iter()
                .map(|f| (f.start_time, f.end_time, f.thumbnail_path.clone()))
                .collect();
            let ids = s.tx(move |c| {
                Box::pin(async move {
                    let mut ids = Vec::with_capacity(specs.len());
                    for (start, end, thumb) in &specs {
                        ids.push(scene_repo::insert(&mut *c, id, *start, *end, Some(thumb)).await?);
                    }
                    omoide_db::clip_index::invalidate(&mut *c, id, None).await?;
                    media::save_processing_state(&mut *c, &row).await?;
                    Ok(ids)
                })
            })?;
            let frames = frames
                .into_iter()
                .zip(ids)
                .map(|(f, scene_id)| VideoFrame {
                    scene: scene_repo::SceneRow {
                        id: scene_id,
                        media_id: id,
                        start_time: f.start_time,
                        end_time: f.end_time,
                        thumbnail_path: Some(f.thumbnail_path),
                    },
                    frame: f.frame,
                })
                .collect();
            Ok(Some(Scenes::Video(frames)))
        }
    }
}

/// `delete_record`: removes the media and its references, then the files.
pub fn delete_record(ctx: &Context, s: &mut Session, media_id: i64) -> Result<bool, TaskError> {
    let thumb_dir = ctx.thumb_dir();
    let converted = ctx
        .settings
        .general
        .omoide_dir()
        .join("converted")
        .join(format!("{media_id}.mp4"));
    let files = s.tx(move |c| {
        Box::pin(async move { media::delete_record(c, media_id, &thumb_dir, &converted).await })
    })?;
    let Some(files) = files else { return Ok(false) };
    cleanup_deleted_files(files.paths);
    Ok(true)
}

/// Remove derived files only after the transaction that deleted their records committed.
pub fn cleanup_deleted_files(paths: Vec<PathBuf>) {
    for path in paths {
        if let Err(e) = std::fs::remove_file(&path)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            // Python lets the error propagate after the commit.
            tracing::warn!("Could not delete {}: {e}", path.display());
        }
    }
}

/// Marks a media as processed by every processor (no scenes, or a
/// processor failed), so it isn't queued again.
fn mark_all_processed(m: &mut MediaRow) {
    m.faces_extracted = true;
    m.ran_auto_tagging = true;
    m.embeddings_created = true;
    if m.laplacian_score.is_none() {
        m.laplacian_score = Some(-1.0);
    }
}

/// `_apply_processors`: runs the active processors in order; the first
/// failure stops the chain and marks the media processed.
fn apply_processors(
    ctx: &Context,
    procs: &mut [Box<dyn MediaProcessor>],
    m: &mut MediaRow,
    scenes: &Scenes,
    s: &mut Session,
    task_id: Option<&str>,
) -> Result<bool, TaskError> {
    if scenes.is_empty() {
        tracing::warn!("Skipping processors for {} due to no scenes.", m.filename);
        mark_all_processed(m);
        s.save_media(m)?;
        return Ok(true);
    }
    for proc in procs.iter_mut().filter(|p| p.active()) {
        if let Some(task_id) = task_id {
            set_task_progress(task_id, Some(&m.path), Some(proc.name()));
        }
        let result = proc.process(ctx, m, s, scenes);
        let failed = match result {
            Ok(true) => false,
            Ok(false) => {
                tracing::error!("Processor '{}' failed for media {}.", proc.name(), m.path);
                tracing::error!(
                    "Marking media {} as processed after '{}' failure to prevent re-queue; please investigate logs above.",
                    m.id,
                    proc.name()
                );
                true
            }
            Err(e) => {
                tracing::error!(
                    "Processor '{}' raised an exception on media {}: {e}",
                    proc.name(),
                    m.path
                );
                tracing::error!(
                    "Marking media {} as processed after exception in '{}' to prevent re-queue; please investigate stack above.",
                    m.id,
                    proc.name()
                );
                true
            }
        };
        if failed {
            mark_all_processed(m);
            s.save_media(m)?;
            return Ok(false);
        }
    }
    Ok(true)
}

/// Whether the file exists (`Path.exists()`: false on errors).
fn exists(path: &str) -> bool {
    !path.is_empty() && Path::new(path).exists()
}

/// Opens the task's session and marks it running; `None` when the task
/// doesn't exist.
fn start_task(s: &mut Session, task_id: &str, reset_processed: bool) -> Result<bool, TaskError> {
    let id = task_id.to_string();
    Ok(s.run(move |c| Box::pin(async move { tasks::start(c, &id, reset_processed).await }))?)
}

fn set_counts(s: &mut Session, task_id: &str, total: i64, processed: i64) -> Result<(), TaskError> {
    let id = task_id.to_string();
    s.run(move |c| Box::pin(async move { tasks::set_counts(c, &id, total, processed).await }))?;
    Ok(())
}

fn finish(s: &mut Session, task_id: &str, st: &'static str) -> Result<(), TaskError> {
    let id = task_id.to_string();
    s.run(move |c| Box::pin(async move { tasks::finish(c, &id, st).await }))?;
    Ok(())
}

fn current_status(s: &mut Session, task_id: &str) -> Result<Option<String>, TaskError> {
    let id = task_id.to_string();
    Ok(s.run(move |c| Box::pin(async move { tasks::status(c, &id).await }))?)
}

fn count_pending(s: &mut Session, conditions: &[&'static str]) -> Result<i64, TaskError> {
    let conds = conditions.to_vec();
    Ok(s.run(move |c| Box::pin(async move { media::count_pending(c, &conds).await }))?)
}

/// Returns true only if this worker claimed and completed the task.
pub fn run_media_processing(
    s: &mut Session,
    ctx: &Context,
    registry: &Registry,
    task_id: &str,
) -> bool {
    match run_media_processing_inner(s, ctx, registry, task_id) {
        Ok(completed) => completed,
        Err(error) => {
            tracing::error!("Unhandled error in run_media_processing (task {task_id}): {error}");
            mark_failed_if_running(s, task_id);
            clear_task_progress(task_id);
            false
        }
    }
}

fn mark_failed_if_running(s: &mut Session, task_id: &str) {
    let id = task_id.to_string();
    let result = s.fresh(move |c| {
        Box::pin(async move { tasks::finish_if(c, &id, &[status::RUNNING], status::FAILED).await })
    });
    if let Err(e) = result {
        tracing::error!("Failed to mark task {task_id} as failed: {e}");
    }
}

fn run_media_processing_inner(
    s: &mut Session,
    ctx: &Context,
    registry: &Registry,
    task_id: &str,
) -> Result<bool, TaskError> {
    let batch_size = match ctx.settings.processors.media_batch_size {
        n if n > 0 => n,
        _ => 100,
    };
    if !start_task(s, task_id, false)? {
        return Ok(false);
    }
    set_task_progress(task_id, None, Some("preparing"));
    let Some(_lock) = heavy_writer("process_media", || is_task_cancelled(s, task_id)) else {
        finish(s, task_id, status::CANCELLED)?;
        clear_task_progress(task_id);
        return Ok(false);
    };
    let mut procs = registry.lock();
    if procs.is_empty() {
        set_task_progress(task_id, None, Some("loading_models"));
        *procs = crate::registry::load_processors();
    }
    for proc in procs.iter_mut() {
        proc.set_active(false);
        // Python lets a model load error escape: the task fails.
        proc.load_model(ctx, s).map_err(|e| TaskError::Load {
            name: proc.name(),
            message: e.to_string(),
        })?;
    }
    let conditions = processing_conditions(&procs);
    let mut total = count_pending(s, &conditions)?;
    let mut processed: i64 = 0;
    set_counts(s, task_id, total, processed)?;

    let mut batch_index = 0u64;
    let mut cancelled = false;
    // F108: a processor that returns success without clearing its pending
    // flag would get the same media back forever; each media runs once.
    let mut seen = std::collections::HashSet::new();
    while !cancelled {
        if is_task_cancelled(s, task_id) {
            tracing::info!("Task cancelled. Stopping before next batch.");
            break;
        }
        let conds = conditions.clone();
        let batch = s.run(move |c| {
            Box::pin(async move { media::fetch_pending(c, &conds, batch_size).await })
        })?;
        if batch.is_empty() {
            tracing::info!("No more media to process. Finishing.");
            break;
        }
        if batch.iter().all(|m| seen.contains(&m.id)) {
            tracing::warn!(
                "The remaining {} media stay pending after processing; stopping.",
                batch.len()
            );
            break;
        }
        let batch: Vec<MediaRow> = batch.into_iter().filter(|m| seen.insert(m.id)).collect();
        tracing::info!("Processing batch of {} media items...", batch.len());
        let mut prefetched: Vec<Option<Prefetch>> = (0..batch.len()).map(|_| None).collect();
        let prefetch = |i: usize, slots: &mut Vec<Option<Prefetch>>| {
            if let Some(m) = batch.get(i)
                && needs_scene_extraction(ctx, m)
            {
                slots[i] = Some(spawn_prefetch(ctx, m));
            }
        };
        for i in 0..PREFETCH_AHEAD {
            prefetch(i, &mut prefetched);
        }
        let mut dirty = false;
        for (index, original) in batch.iter().enumerate() {
            prefetch(index + PREFETCH_AHEAD, &mut prefetched);
            let pending = prefetched[index].take();
            if is_task_cancelled(s, task_id) {
                tracing::info!("Task cancelled mid-batch. Stopping.");
                cancelled = true;
                break;
            }
            let mut m = original.clone();
            if !exists(&m.path) {
                if m.missing_since.is_none() {
                    m.missing_since = Some(utc_now());
                    s.save_media(&m)?;
                    dirty = true;
                }
                continue;
            }
            if m.missing_since.is_some() {
                m.missing_since = None;
                m.missing_confirmed = false;
                s.save_media(&m)?;
            }
            tracing::info!("Processing: {}", m.filename);
            set_task_progress(task_id, Some(&m.path), Some("extracting_scenes"));
            let Some(scenes) = get_or_extract_scenes(ctx, &mut m, s, pending)? else {
                // deleted
                dirty = true;
                set_task_progress(task_id, None, Some("idle"));
                continue;
            };
            if scenes.is_empty() && !exists(&m.path) {
                dirty = true;
                set_task_progress(task_id, None, Some("idle"));
                continue;
            }
            apply_processors(ctx, &mut procs, &mut m, &scenes, s, Some(task_id))?;
            s.save_media(&m)?;
            processed += 1;
            dirty = true;
            set_counts(s, task_id, total, processed)?;
            set_task_progress(task_id, None, Some("idle"));
        }
        // Drop prefetches a cancelled run won't use (they finish first).
        for handle in prefetched.into_iter().flatten() {
            let _ = handle.join();
        }
        batch_index += 1;
        if dirty && batch_index.is_multiple_of(5) {
            // Recounting tracks records deleted by processors.
            total = processed + count_pending(s, &conditions)?;
            set_counts(s, task_id, total, processed)?;
        }
    }
    for proc in procs.iter_mut() {
        proc.unload();
    }
    total = processed + count_pending(s, &conditions)?;
    set_counts(s, task_id, total, processed)?;
    let id = task_id.to_string();
    let completed = s.run(move |c| {
        Box::pin(
            async move { tasks::finish_if(c, &id, &[status::RUNNING], status::COMPLETED).await },
        )
    })?;
    if !completed && current_status(s, task_id)?.as_deref() == Some(status::CANCELLED) {
        finish(s, task_id, status::CANCELLED)?;
    }
    clear_task_progress(task_id);
    Ok(completed)
}

/// `run_single_processor(task_id, name, force)`: one processor over all
/// media; `force` resets each item and reprocesses everything.
pub fn run_single_processor(
    s: &mut Session,
    ctx: &Context,
    registry: &Registry,
    task_id: &str,
    processor_name: &str,
    force: bool,
) -> Result<(), TaskError> {
    if !PROCESSOR_NAMES.contains(&processor_name) {
        tracing::error!("Processor '{processor_name}' not found.");
        return Ok(());
    }
    if !start_task(s, task_id, false)? {
        return Ok(());
    }
    set_task_progress(task_id, None, Some("preparing"));
    let Some(_lock) = heavy_writer(&format!("run_processor_{processor_name}"), || {
        is_task_cancelled(s, task_id)
    }) else {
        finish(s, task_id, status::CANCELLED)?;
        clear_task_progress(task_id);
        return Ok(());
    };
    let mut procs = registry.lock();
    if procs.is_empty() {
        *procs = crate::registry::load_processors();
    }
    let target = procs
        .iter_mut()
        .find(|p| p.name() == processor_name)
        .expect("registered processor");
    target.load_model(ctx, s).map_err(|e| TaskError::Load {
        name: target.name(),
        message: e.to_string(),
    })?;
    target.set_active(true);
    let pending = if force {
        None
    } else {
        target.pending_condition()
    };
    let offset_paging = force || pending.is_none();
    let count = |s: &mut Session| -> Result<i64, TaskError> {
        Ok(s.run(move |c| Box::pin(async move { media::count_processable(c, pending).await }))?)
    };
    let mut total = count(s)?;
    let mut processed = 0i64;
    set_counts(s, task_id, total, processed)?;
    let mut offset = 0i64;
    // F108: a processor that leaves its pending flag unset would get the
    // same media back in every batch; each media runs once per task.
    let mut seen = std::collections::HashSet::new();
    'batches: loop {
        if is_task_cancelled(s, task_id) {
            tracing::info!("Task cancelled. Stopping before next batch.");
            break;
        }
        let off = offset;
        let batch = s.run(move |c| {
            Box::pin(async move {
                media::fetch_processable(c, pending, offset_paging, off, SINGLE_BATCH).await
            })
        })?;
        if batch.is_empty() {
            break;
        }
        tracing::info!(
            "Processor '{processor_name}': processing batch of {} items (offset {offset}).",
            batch.len()
        );
        if !offset_paging && batch.iter().all(|m| seen.contains(&m.id)) {
            tracing::warn!(
                "Processor '{processor_name}': the remaining media stay pending; stopping."
            );
            break;
        }
        for original in &batch {
            if !seen.insert(original.id) {
                continue;
            }
            if is_task_cancelled(s, task_id) {
                break 'batches;
            }
            let mut m = original.clone();
            if !exists(&m.path) {
                if m.missing_since.is_none() {
                    m.missing_since = Some(utc_now());
                    s.save_media(&m)?;
                }
                offset += 1;
                continue;
            }
            if force && let Err(e) = target.reset_for_media(ctx, &mut m, s) {
                tracing::error!(
                    "Processor '{processor_name}' reset failed for media {}: {e}",
                    m.path
                );
            }
            s.save_media(&m)?;
            set_task_progress(task_id, Some(&m.path), Some("extracting_scenes"));
            let scenes = get_or_extract_scenes(ctx, &mut m, s, None)?;
            if let Some(scenes) = scenes {
                if !scenes.is_empty() || target.handles_empty_scenes() {
                    set_task_progress(task_id, Some(&m.path), Some(processor_name));
                    if let Err(e) = target.process(ctx, &mut m, s, &scenes) {
                        // Python lets it escape and the task crashes; logged
                        // per media instead (F108).
                        tracing::error!(
                            "Processor '{processor_name}' raised on media {}: {e}",
                            m.path
                        );
                    }
                    s.save_media(&m)?;
                } else if exists(&m.path) {
                    mark_all_processed(&mut m);
                    s.save_media(&m)?;
                }
            }
            processed += 1;
            set_counts(s, task_id, total, processed)?;
            set_task_progress(task_id, None, Some("idle"));
        }
        if offset_paging {
            offset += batch.len() as i64;
        }
    }
    target.unload();
    // F108: forced (and paged) runs count everything as pending again, so
    // Python's final total doubled; nothing remains of those runs.
    let remaining = if offset_paging { 0 } else { count(s)? };
    total = processed + remaining;
    set_counts(s, task_id, total, processed)?;
    let st = if is_task_cancelled(s, task_id) {
        status::CANCELLED
    } else {
        status::COMPLETED
    };
    finish(s, task_id, st)?;
    clear_task_progress(task_id);
    Ok(())
}

/// A library-wide processor job with a durable queue. Claiming is atomic, so
/// duplicate/stale dispatches cannot run the same saved task concurrently.
pub fn run_saved_processor(
    s: &mut Session,
    ctx: &Context,
    registry: &Registry,
    task_id: &str,
) -> Result<(), TaskError> {
    let id = task_id.to_string();
    let claimed = s.run(move |c| Box::pin(async move {
        Ok(sqlx::query("UPDATE processingtask SET status = 'running', started_at = COALESCE(started_at, ?), finished_at = NULL WHERE id = ? AND status = 'pending'")
            .bind(utc_now()).bind(id).execute(c).await?.rows_affected() == 1)
    }))?;
    if !claimed {
        return Ok(());
    }
    let stopped = |s: &Session| {
        let id = task_id.to_string();
        s.fresh(move |c| Box::pin(async move { tasks::status(c, &id).await }))
            .map_or(true, |v| v.as_deref() != Some(status::RUNNING))
    };
    set_task_progress(task_id, None, Some("preparing"));
    let lock = heavy_writer("saved_processor", || stopped(s));
    if lock.is_some() && !stopped(s) {
        let id = task_id.to_string();
        let run = s
            .run(move |c| Box::pin(async move { processor_runs::get(c, &id).await }))?
            .ok_or_else(|| TaskError::Failed("Saved processor run not found".into()))?;
        let mut procs = registry.lock();
        if procs.is_empty() {
            *procs = crate::registry::load_processors();
        }
        let target = procs
            .iter_mut()
            .find(|p| p.name() == run.processor_name)
            .ok_or_else(|| TaskError::Failed("Saved processor is not available".into()))?;
        // Always unload on pause, cancellation or error, releasing inference resources.
        let outcome = (|| -> Result<(), TaskError> {
            target.load_model(ctx, s).map_err(|e| TaskError::Load {
                name: target.name(),
                message: e.to_string(),
            })?;
            target.set_active(true);
            if stopped(s) {
                return Ok(());
            }
            let id = task_id.to_string();
            let pending = if run.force {
                None
            } else {
                target.pending_condition()
            };
            s.tx(move |c| {
                Box::pin(async move { processor_runs::initialize(c, &id, pending).await })
            })?;
            'batches: loop {
                if stopped(s) {
                    break;
                }
                let id = task_id.to_string();
                let batch =
                    s.run(move |c| Box::pin(async move { processor_runs::next(c, &id).await }))?;
                if batch.is_empty() {
                    break;
                }
                for media_id in batch {
                    if stopped(s) {
                        break 'batches;
                    }
                    let mut item = s.run(move |c| Box::pin(media::get(c, media_id)))?;
                    if let Some(m) = &mut item {
                        if !exists(&m.path) {
                            if m.missing_since.is_none() {
                                m.missing_since = Some(utc_now());
                            }
                        } else if m.missing_since.is_none() && m.processing_error.is_none() {
                            if run.force
                                && let Err(error) = target.reset_for_media(ctx, m, s)
                            {
                                crate::state::record_task_failure(
                                    task_id,
                                    &m.path,
                                    &error.to_string(),
                                );
                            }
                            s.save_media(m)?;
                            set_task_progress(task_id, Some(&m.path), Some("extracting_scenes"));
                            if let Some(scenes) = get_or_extract_scenes(ctx, m, s, None)? {
                                if !scenes.is_empty() || target.handles_empty_scenes() {
                                    set_task_progress(
                                        task_id,
                                        Some(&m.path),
                                        Some(&run.processor_name),
                                    );
                                    match target.process(ctx, m, s, &scenes) {
                                        Ok(true) => {}
                                        Ok(false) => crate::state::record_task_failure(
                                            task_id,
                                            &m.path,
                                            "Processor could not process this file",
                                        ),
                                        Err(error) => crate::state::record_task_failure(
                                            task_id,
                                            &m.path,
                                            &error.to_string(),
                                        ),
                                    }
                                } else if exists(&m.path) {
                                    mark_all_processed(m);
                                }
                            } else {
                                item = None;
                            }
                        }
                    }
                    let id = task_id.to_string();
                    // The completion checkpoint and final media flags commit together.
                    s.tx(move |c| {
                        Box::pin(async move {
                            if let Some(m) = item {
                                media::save_processing_state(&mut *c, &m).await?;
                            }
                            processor_runs::complete_item(c, &id, media_id).await
                        })
                    })?;
                    set_task_progress(task_id, None, Some("idle"));
                }
            }
            Ok(())
        })();
        target.unload();
        outcome?;
    }
    // Keep PAUSING until all resources and the writer lock have been released.
    drop(lock);
    let id = task_id.to_string();
    s.tx(move |c| {
        Box::pin(async move {
            match tasks::status(&mut *c, &id).await?.as_deref() {
                Some(status::PAUSING) => tasks::set_status(c, &id, status::PAUSED).await?,
                Some(status::RUNNING) => {
                    let initialized = processor_runs::get(&mut *c, &id)
                        .await?
                        .is_some_and(|r| r.initialized);
                    if initialized && processor_runs::next(&mut *c, &id).await?.is_empty() {
                        tasks::finish(c, &id, status::COMPLETED).await?;
                    } else {
                        // A transient status read failure stops work conservatively;
                        // it must never turn an unfinished queue into completion.
                        tasks::set_status(c, &id, status::PAUSED).await?;
                    }
                }
                _ => {}
            }
            Ok(())
        })
    })?;
    clear_task_progress(task_id);
    Ok(())
}

/// `run_processors_for_media(task_id, names, ids)`: the named processors in
/// registry order over the given media, each media reset first.
pub fn run_processors_for_media(
    s: &mut Session,
    ctx: &Context,
    registry: &Registry,
    task_id: &str,
    processor_names: &[String],
    media_ids: &[i64],
) -> Result<(), TaskError> {
    if !PROCESSOR_NAMES
        .iter()
        .any(|p| processor_names.iter().any(|n| n == p))
    {
        tracing::error!("None of the requested processors were found: {processor_names:?}");
        return Ok(());
    }
    if !start_task(s, task_id, false)? {
        return Ok(());
    }
    let targets = PROCESSOR_NAMES
        .iter()
        .filter(|p| processor_names.iter().any(|n| n == *p))
        .count();
    let total = (media_ids.len() * targets) as i64;
    let mut processed = 0i64;
    set_counts(s, task_id, total, processed)?;
    set_task_progress(task_id, None, Some("preparing"));
    let Some(_lock) = heavy_writer("run_processors_for_media", || is_task_cancelled(s, task_id))
    else {
        finish(s, task_id, status::CANCELLED)?;
        clear_task_progress(task_id);
        return Ok(());
    };
    let mut procs = registry.lock();
    if procs.is_empty() {
        *procs = crate::registry::load_processors();
    }
    'targets: for target in procs
        .iter_mut()
        .filter(|p| processor_names.iter().any(|n| n == p.name()))
    {
        if is_task_cancelled(s, task_id) {
            break;
        }
        target.load_model(ctx, s).map_err(|e| TaskError::Load {
            name: target.name(),
            message: e.to_string(),
        })?;
        target.set_active(true);
        for chunk in media_ids.chunks(SINGLE_BATCH as usize) {
            if is_task_cancelled(s, task_id) {
                target.unload();
                break 'targets;
            }
            let ids = chunk.to_vec();
            let batch = s.run(move |c| {
                Box::pin(async move { media::fetch_present_by_ids(c, &ids).await })
            })?;
            for original in &batch {
                if is_task_cancelled(s, task_id) {
                    target.unload();
                    break 'targets;
                }
                let mut m = original.clone();
                if !exists(&m.path) {
                    processed += 1;
                    continue;
                }
                if let Err(e) = target.reset_for_media(ctx, &mut m, s) {
                    tracing::error!(
                        "Processor '{}' reset failed for media {}: {e}",
                        target.name(),
                        m.path
                    );
                }
                s.save_media(&m)?;
                set_task_progress(task_id, Some(&m.path), Some("extracting_scenes"));
                if let Some(scenes) = get_or_extract_scenes(ctx, &mut m, s, None)?
                    && (!scenes.is_empty() || target.handles_empty_scenes())
                {
                    set_task_progress(task_id, Some(&m.path), Some(target.name()));
                    if let Err(e) = target.process(ctx, &mut m, s, &scenes) {
                        tracing::error!(
                            "Processor '{}' raised on media {}: {e}",
                            target.name(),
                            m.path
                        );
                    }
                    s.save_media(&m)?;
                }
                processed += 1;
                set_counts(s, task_id, total, processed)?;
                set_task_progress(task_id, None, Some("idle"));
            }
        }
        target.unload();
    }
    let st = if is_task_cancelled(s, task_id) {
        status::CANCELLED
    } else {
        status::COMPLETED
    };
    finish(s, task_id, st)?;
    clear_task_progress(task_id);
    Ok(())
}
