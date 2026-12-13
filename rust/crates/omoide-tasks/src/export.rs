//! `app/tasks/export.py`: copy or move every original showing a person (its
//! faces' media and its manual media links) into a folder.

use std::path::{Path, PathBuf};

use crate::media_processing::TaskError;
use crate::processor::Context;
use crate::session::Session;
use crate::state::{clear_task_progress, record_task_failure, set_task_progress};
use omoide_config::pypath::{expand_user, resolve_path_safe};
use omoide_db::repo::tasks::{self, status};
use omoide_media::pyfs::{copy2, path_eq, py_stem, py_suffix, shutil_move};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportMode {
    Copy,
    Move,
}

impl ExportMode {
    pub fn as_str(self) -> &'static str {
        match self {
            ExportMode::Copy => "copy",
            ExportMode::Move => "move",
        }
    }
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct ExportMedia {
    id: i64,
    path: String,
    filename: String,
}

/// `_resolve_media_source`: the stored path itself when absolute, then
/// joined to each media directory; the first that resolves to a file.
fn resolve_media_source(ctx: &Context, path_value: &str) -> Option<PathBuf> {
    let raw = expand_user(Path::new(path_value));
    let mut candidates = Vec::new();
    if raw.is_absolute() {
        candidates.push(raw.clone());
    }
    for (dir, _read_only) in ctx.settings.general.resolved_media_dirs() {
        candidates.push(dir.join(&raw));
    }
    candidates
        .into_iter()
        .map(|c| resolve_path_safe(&c))
        .find(|p| p.is_file())
}

/// `_available_destination`: `<dir>/<name>`, else `<stem> (n)<suffix>`
/// (stem `media` when empty).
fn available_destination(dir: &Path, filename: &str) -> PathBuf {
    let requested = Path::new(filename);
    let name = requested
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    let candidate = dir.join(&name);
    if !candidate.exists() {
        return candidate;
    }
    let stem = Some(py_stem(requested))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "media".into());
    let suffix = py_suffix(requested);
    (1..)
        .map(|i| dir.join(format!("{stem} ({i}){suffix}")))
        .find(|c| !c.exists())
        .expect("unbounded")
}

/// `_export_one`: a skip reason, or `None` when the file was exported.
/// Errors (the `Err` text) are recorded by the caller like Python's
/// exceptions.
fn export_one(
    s: &mut Session,
    ctx: &Context,
    media: &ExportMedia,
    destination: &Path,
    mode: ExportMode,
) -> Result<Option<String>, String> {
    let Some(source) = resolve_media_source(ctx, &media.path) else {
        return Ok(Some("File not found".into()));
    };
    if source.parent().is_some_and(|p| path_eq(p, destination)) {
        return Ok(Some("File is already in the selected folder".into()));
    }
    if mode == ExportMode::Move
        && let Err(e) = ctx.settings.general.ensure_media_path_writable(&source)
    {
        return Ok(Some(e.to_string()));
    }
    let target = available_destination(destination, &media.filename);
    if mode == ExportMode::Copy {
        copy2(&source, &target).map_err(|e| e.to_string())?;
        return Ok(None);
    }
    shutil_move(&source, &target).map_err(|e| e.to_string())?;
    let (id, path) = (media.id, target.to_string_lossy().into_owned());
    let filename = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let saved = s.run(move |c| {
        Box::pin(async move {
            sqlx::query("UPDATE media SET path = ?, filename = ? WHERE id = ?")
                .bind(path)
                .bind(filename)
                .bind(id)
                .execute(c)
                .await
        })
    });
    if let Err(e) = saved {
        // Keep the database and the files in sync.
        if let Err(back) = shutil_move(&target, &source) {
            tracing::error!(
                "Failed to roll back moved media {}: {back}",
                target.display()
            );
        }
        return Err(e.to_string());
    }
    Ok(None)
}

/// `run_person_media_export(task_id, person_id, destination_dir, mode)`:
/// every unique original (by media id) is copied or moved; skips and errors
/// are recorded under the media's filename. No lock; the destination is
/// not created.
pub fn run_person_media_export(
    s: &mut Session,
    ctx: &Context,
    task_id: &str,
    person_id: i64,
    destination: &Path,
    mode: ExportMode,
) -> Result<(), TaskError> {
    let id = task_id.to_string();
    if s.run(move |c| Box::pin(async move { tasks::get(c, &id).await }))?
        .is_none()
    {
        tracing::error!("Task {task_id} not found.");
        return Ok(());
    }
    let items: Vec<ExportMedia> = s.run(move |c| {
        Box::pin(async move {
            sqlx::query_as(
                "SELECT media.id, media.path, media.filename FROM media WHERE media.id IN \
                 (SELECT DISTINCT anon_1.media_id FROM \
                 (SELECT face.media_id AS media_id FROM face WHERE face.person_id = ? \
                 UNION ALL SELECT personmedialink.media_id AS media_id FROM personmedialink \
                 WHERE personmedialink.person_id = ?) AS anon_1) ORDER BY media.id",
            )
            .bind(person_id)
            .bind(person_id)
            .fetch_all(c)
            .await
        })
    })?;
    let (id, total) = (task_id.to_string(), items.len() as i64);
    let started = s.run(move |c| {
        Box::pin(async move {
            if !tasks::start(&mut *c, &id, true).await? {
                return Ok(false);
            }
            tasks::set_total(c, &id, total).await?;
            Ok(true)
        })
    })?;
    if !started {
        return Ok(());
    }
    for (done, media) in items.iter().enumerate() {
        let id = task_id.to_string();
        if s.run(move |c| Box::pin(async move { tasks::status(c, &id).await }))?
            .as_deref()
            == Some(status::CANCELLED)
        {
            tracing::info!("Person media export {task_id} cancelled.");
            break;
        }
        set_task_progress(task_id, Some(&media.filename), Some(mode.as_str()));
        let reason = match export_one(s, ctx, media, destination, mode) {
            Ok(reason) => reason,
            Err(e) => {
                tracing::warn!(
                    "Failed to {} media {} for person {person_id}: {e}",
                    mode.as_str(),
                    media.path
                );
                Some(e)
            }
        };
        if let Some(reason) = reason.filter(|r| !r.is_empty()) {
            record_task_failure(task_id, &media.filename, &reason);
        }
        let processed = done as i64 + 1;
        let id = task_id.to_string();
        s.run(move |c| {
            Box::pin(async move {
                sqlx::query("UPDATE processingtask SET processed = ? WHERE id = ?")
                    .bind(processed)
                    .bind(&id)
                    .execute(c)
                    .await
                    .map(|_| ())
            })
        })?;
    }
    let id = task_id.to_string();
    s.run(move |c| {
        Box::pin(async move {
            let st = match tasks::status(&mut *c, &id).await?.as_deref() {
                Some(status::CANCELLED) => status::CANCELLED,
                _ => status::COMPLETED,
            };
            tasks::finish(c, &id, st).await
        })
    })?;
    clear_task_progress(task_id);
    Ok(())
}
