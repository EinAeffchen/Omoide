//! `app/tasks/conversion.py` and the database half of
//! `app/conversion.py::convert_media`: one video on request
//! (`run_convert_media`, progress in percent) and every unplayable video
//! after a scan (`run_convert_unplayable_videos`, the chain's
//! `convert_videos` step).

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use crate::media_processing::{TaskError, is_task_cancelled};
use crate::pipeline::mark_crashed;
use crate::processor::Context;
use crate::session::Session;
use crate::state::{clear_task_progress, record_task_failure, set_task_progress};
use omoide_config::VideoConversionMode;
use omoide_db::repo::tasks::{self, status};
use omoide_media::accel::get_ffmpeg_accel_config;
use omoide_media::conversion::{
    ConversionError, available_name, convert_file, converted_copy_path, existing_converted_copy,
    is_browser_playable, with_mp4_suffix,
};
use omoide_media::pyfs::{path_eq, shutil_move};

/// The media columns conversion needs.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct VideoRow {
    pub id: i64,
    pub path: String,
    pub filename: String,
}

/// `convert_media(session, media, mode, on_progress, cancelled)`: makes the
/// video playable and returns the playable file. `keep_original` writes the
/// copy to `<omoide_dir>/converted/<id>.mp4`; anything else replaces the
/// original by `<name>.mp4` (a free name when another file has it), then
/// updates the media's path, filename and size and drops a stale kept copy.
pub fn convert_media(
    s: &RefCell<&mut Session>,
    ctx: &Context,
    media: &VideoRow,
    mode: VideoConversionMode,
    on_progress: Option<&mut dyn FnMut(i64)>,
    cancelled: &dyn Fn() -> bool,
) -> Result<PathBuf, ConversionError> {
    let general = &ctx.settings.general;
    let source = Path::new(&media.path);
    if !source.is_file() {
        return Err(ConversionError::Failed(format!(
            "File not found: {}",
            source.display()
        )));
    }
    let ffmpeg = ctx.ffmpeg.as_deref();
    let accel = get_ffmpeg_accel_config(ctx.settings.processors.prefer_gpu, || ctx.ffmpeg.clone());
    let omoide_dir = general.omoide_dir();
    if mode == VideoConversionMode::KeepOriginal {
        let target = converted_copy_path(&omoide_dir, media.id);
        convert_file(ffmpeg, &accel, source, &target, on_progress, cancelled)?;
        return Ok(target);
    }
    general
        .ensure_media_path_writable(source)
        .map_err(|e| ConversionError::NotWritable(e.to_string()))?;
    let staging = omoide_dir
        .join("converted")
        .join(format!("{}.replace.mp4", media.id));
    convert_file(ffmpeg, &accel, source, &staging, on_progress, cancelled)?;
    let mut final_path = with_mp4_suffix(source);
    let same = path_eq(&final_path, source);
    if !same {
        final_path = available_name(&final_path);
    }
    let moved = shutil_move(&staging, &final_path).and_then(|()| {
        if same {
            Ok(())
        } else {
            std::fs::remove_file(source)
        }
    });
    if let Err(e) = moved {
        let _ = std::fs::remove_file(&staging);
        return Err(e.into());
    }
    let size = std::fs::metadata(&final_path)?.len() as i64;
    let (id, path) = (media.id, final_path.to_string_lossy().into_owned());
    let filename = final_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    s.borrow_mut()
        .tx(move |c| {
            Box::pin(async move {
                omoide_db::clip_index::invalidate(c, id, None).await?;
                sqlx::query(
                    "UPDATE media SET path=?, filename=?, size=?, embeddings_created=0 WHERE id=?",
                )
                .bind(path)
                .bind(filename)
                .bind(size)
                .bind(id)
                .execute(c)
                .await
            })
        })
        .map_err(|e| ConversionError::Failed(format!("database: {e}")))?;
    // The original is gone; a kept copy of it would now be stale.
    let _ = std::fs::remove_file(converted_copy_path(&omoide_dir, media.id));
    Ok(final_path)
}

/// `_start`: running, start time, `total`, `processed = 0`.
fn start(s: &mut Session, task_id: &str, total: i64) -> Result<bool, TaskError> {
    let id = task_id.to_string();
    Ok(s.run(move |c| {
        Box::pin(async move {
            if !tasks::start(&mut *c, &id, true).await? {
                return Ok(false);
            }
            tasks::set_total(c, &id, total).await?;
            Ok(true)
        })
    })?)
}

/// `_finish`: the status unless cancelled, the finish time either way.
fn finish(s: &mut Session, task_id: &str, final_status: &'static str) -> Result<(), TaskError> {
    let id = task_id.to_string();
    s.run(move |c| {
        Box::pin(async move {
            let st = match tasks::status(&mut *c, &id).await?.as_deref() {
                Some(status::CANCELLED) => status::CANCELLED,
                _ => final_status,
            };
            tasks::finish(c, &id, st).await
        })
    })?;
    Ok(())
}

fn set_processed(s: &mut Session, task_id: &str, processed: i64) -> sqlx::Result<()> {
    let id = task_id.to_string();
    s.run(move |c| {
        Box::pin(async move {
            sqlx::query("UPDATE processingtask SET processed = ? WHERE id = ?")
                .bind(processed)
                .bind(id)
                .execute(c)
                .await
                .map(|_| ())
        })
    })
}

fn media_row(s: &mut Session, media_id: i64) -> sqlx::Result<Option<VideoRow>> {
    s.run(move |c| {
        Box::pin(async move {
            sqlx::query_as("SELECT id, path, filename FROM media WHERE id = ?")
                .bind(media_id)
                .fetch_optional(c)
                .await
        })
    })
}

/// `run_convert_media(task_id, media_id, mode)`: progress in percent
/// (`total = 100`), committed when it grows. A failure (cancel included) is
/// recorded and ends the task `failed` (a cancelled task stays cancelled).
///
/// Fix F129: a finished conversion ends at `processed = 100` (Python's
/// `_finish` refreshes the task first, dropping the unsaved 100, so it keeps
/// the last percentage).
pub fn run_convert_media(
    s: &mut Session,
    ctx: &Context,
    task_id: &str,
    media_id: i64,
    mode: VideoConversionMode,
) -> Result<(), TaskError> {
    let id = task_id.to_string();
    let task = s.run(move |c| Box::pin(async move { tasks::get(c, &id).await }))?;
    let media = media_row(s, media_id)?;
    let (Some(_), Some(media)) = (task, media) else {
        tracing::error!("Conversion task {task_id}: task or media missing");
        return Ok(());
    };
    if !start(s, task_id, 100)? {
        return Ok(());
    }
    let shared = RefCell::new(&mut *s);
    let mut processed = 0i64;
    let mut db_error = None;
    let mut progress = |pct: i64| {
        if pct > processed {
            processed = pct;
            if let Err(e) = set_processed(&mut shared.borrow_mut(), task_id, pct) {
                db_error.get_or_insert(e);
            }
        }
        set_task_progress(task_id, Some(&format!("{pct}%")), Some("converting video"));
    };
    let cancelled = || is_task_cancelled(&shared.borrow(), task_id);
    let result = convert_media(&shared, ctx, &media, mode, Some(&mut progress), &cancelled);
    if let Some(e) = db_error {
        return Err(e.into());
    }
    match result {
        Ok(_) => {
            set_processed(s, task_id, 100)?;
            finish(s, task_id, status::COMPLETED)?;
        }
        Err(e) => {
            tracing::warn!("Conversion of {} failed: {e}", media.path);
            record_task_failure(task_id, &media.path, &e.to_string());
            finish(s, task_id, status::FAILED)?;
        }
    }
    clear_task_progress(task_id);
    Ok(())
}

/// `run_convert_unplayable_videos(task_id, mode)`: every present, error-free
/// video without a kept copy that the browser can't play is converted with
/// `mode` (default: `video.auto_convert`; `off` does nothing and leaves the
/// task untouched, like Python, whose callers never get there).
pub fn run_convert_unplayable_videos(
    s: &mut Session,
    ctx: &Context,
    task_id: &str,
    mode: Option<VideoConversionMode>,
) -> Result<(), TaskError> {
    let mode = mode
        .filter(|m| *m != VideoConversionMode::Off)
        .unwrap_or(ctx.settings.video.auto_convert);
    if mode == VideoConversionMode::Off {
        tracing::info!("Automatic video conversion is off; nothing to do.");
        return Ok(());
    }
    let id = task_id.to_string();
    if s.run(move |c| Box::pin(async move { tasks::get(c, &id).await }))?
        .is_none()
    {
        return Ok(());
    }
    // No ORDER BY, like Python's query.
    let videos: Vec<VideoRow> = s.run(|c| {
        Box::pin(async move {
            sqlx::query_as(
                "SELECT id, path, filename FROM media WHERE duration IS NOT NULL \
                 AND missing_since IS NULL AND processing_error IS NULL",
            )
            .fetch_all(c)
            .await
        })
    })?;
    if !start(s, task_id, videos.len() as i64)? {
        return Ok(());
    }
    let omoide_dir = ctx.settings.general.omoide_dir();
    let (mut converted, mut processed) = (0usize, 0i64);
    for media in &videos {
        if is_task_cancelled(s, task_id) {
            break;
        }
        set_task_progress(task_id, Some(&media.filename), Some("checking videos"));
        let needs_work = existing_converted_copy(&omoide_dir, media.id).is_none()
            && !is_browser_playable(Path::new(&media.path));
        if needs_work {
            set_task_progress(task_id, Some(&media.filename), Some("converting video"));
            let shared = RefCell::new(&mut *s);
            let cancelled = || is_task_cancelled(&shared.borrow(), task_id);
            match convert_media(&shared, ctx, media, mode, None, &cancelled) {
                Ok(_) => converted += 1,
                Err(e) => {
                    tracing::warn!("Conversion of {} failed: {e}", media.path);
                    record_task_failure(task_id, &media.path, &e.to_string());
                }
            }
        }
        processed += 1;
        set_processed(s, task_id, processed)?;
    }
    tracing::info!(
        "Converted {converted} of {} videos ({}).",
        videos.len(),
        serde_json::to_value(mode)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default()
    );
    finish(s, task_id, status::COMPLETED)?;
    clear_task_progress(task_id);
    Ok(())
}

/// The chain's `convert_videos` step ([`crate::pipeline::Followups`]): a
/// crash marks the task failed.
pub fn convert_videos(s: &mut Session, ctx: &Context, task_id: &str) {
    if let Err(e) = run_convert_unplayable_videos(s, ctx, task_id, None) {
        mark_crashed(s, task_id, &e);
    }
}
