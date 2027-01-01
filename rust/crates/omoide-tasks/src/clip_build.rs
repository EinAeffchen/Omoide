//! A replacement CLIP index builds alongside the active index. Each committed
//! coverage row is a restart checkpoint for the media and its scene vectors.

use crate::concurrency::heavy_writer;
use crate::media_processing::TaskError;
use crate::processor::Context;
use crate::processors::EmbeddingExtractor;
use crate::session::Session;
use crate::state::{clear_task_progress, set_task_progress};
use omoide_config::pypath::{is_within, resolve_path_safe};
use omoide_db::clip_index;
use omoide_db::repo::tasks::{self, status};
use omoide_db::repo::{scan, utc_now};
use std::path::Path;

pub const TASK_TYPE: &str = "rebuild_clip_index";

pub fn run(s: &mut Session, ctx: &Context, task: &str) -> Result<(), TaskError> {
    let outcome = build(s, ctx, task);
    clear_task_progress(task);
    outcome
}

fn build(s: &mut Session, ctx: &Context, task: &str) -> Result<(), TaskError> {
    let id = task.to_owned();
    let started = s.run(move |c| Box::pin(async move { tasks::start(c, &id, false).await }))?;
    if !started {
        return Ok(());
    }
    let stopped = |s: &Session| {
        let id = task.to_owned();
        !matches!(s.fresh(move |c| Box::pin(async move { tasks::status(c, &id).await })), Ok(Some(state)) if state == status::RUNNING)
    };
    let Some(_writer) = heavy_writer(TASK_TYPE, || stopped(s)) else {
        return pause_if_requested(s, task);
    };
    let selection = s
        .run(|c| Box::pin(clip_index::selection(c)))?
        .filter(|selection| selection.task_id.as_deref() == Some(task))
        .ok_or_else(|| TaskError::Failed("The CLIP build selection changed.".into()))?;
    let index_id = selection
        .pending_id
        .ok_or_else(|| TaskError::Failed("The CLIP build target is missing.".into()))?;
    let target = s.run(|c| Box::pin(clip_index::lookup(c, index_id)))?;
    let mut encoder = EmbeddingExtractor::for_index(target);
    set_task_progress(
        task,
        Some(target.model.model_name()),
        Some("loading_models"),
    );
    let (total, done) = s.run(|c| Box::pin(clip_index::build_counts(c, target)))?;
    let id = task.to_owned();
    s.run(move |c| Box::pin(async move { tasks::set_counts(c, &id, total, done).await }))?;
    if total > 0
        && let Err(error) = encoder.encoder(ctx)
    {
        save_failure(s, task, target.model.model_name(), &error.to_string())?;
        return Err(TaskError::Failed(error.to_string()));
    }

    loop {
        let mut after = i64::MIN;
        let mut failed = false;
        loop {
            if stopped(s) {
                return pause_if_requested(s, task);
            }
            let batch = s.run(|c| Box::pin(clip_index::build_batch(c, target, after)))?;
            if batch.is_empty() {
                break;
            }
            for media in batch {
                if stopped(s) {
                    return pause_if_requested(s, task);
                }
                after = media.id;
                set_task_progress(task, Some(&media.path), Some("rebuild_clip_index"));
                let path = media.path.clone();
                if matches!(Path::new(&path).try_exists(), Ok(false))
                    && media_folder_available(ctx, Path::new(&path))
                {
                    let (id, task) = (media.id, task.to_owned());
                    s.run(move |c| {
                        Box::pin(async move {
                            clip_index::clear_build_failure(&mut *c, &task, &path).await?;
                            scan::set_missing(c, id, Some(&utc_now()), false).await
                        })
                    })?;
                    continue;
                }
                match encoder.index_media(ctx, &media, s, None, true) {
                    Ok(true) => {
                        let id = task.to_owned();
                        s.run(move |c| Box::pin(async move {
                            clip_index::clear_build_failure(&mut *c, &id, &path).await?;
                            sqlx::query("UPDATE processingtask SET processed=processed+1, total=max(total,processed+1) WHERE id=?")
                                .bind(id).execute(c).await?;
                            Ok(())
                        }))?;
                    }
                    Ok(false) => {}
                    Err(error) => {
                        failed = true;
                        save_failure(s, task, &path, &error.to_string())?;
                    }
                }
            }
        }
        let id = task.to_owned();
        let activated = s.tx(move |c| {
            Box::pin(async move {
                let Some(selection) = clip_index::selection(c).await? else {
                    return Ok(false);
                };
                if selection.task_id.as_deref() != Some(&id)
                    || tasks::status(c, &id).await?.as_deref() != Some(status::RUNNING)
                {
                    return Ok(false);
                }
                let (total, done) = clip_index::build_counts(c, target).await?;
                tasks::set_counts(c, &id, total, done).await?;
                if total != done {
                    return Ok(false);
                }
                if clip_index::has_paused_consumers(c).await? {
                    clip_index::build_failure(
                        c, &id, target.model.model_name(),
                        "Resume or cancel paused embedding or tagging jobs before restarting this build.",
                    ).await?;
                    tasks::finish_if(c, &id, &[status::RUNNING], status::FAILED).await?;
                    return Ok(false);
                }
                sqlx::query(
                    "UPDATE clip_selection SET active_id=?, pending_id=NULL, task_id=NULL,
                         legacy_resolved=1, generation=generation+1, freed_pages=NULL",
                )
                .bind(target.id())
                .execute(&mut *c)
                .await?;
                if selection.free_previous {
                    let mut pages = 0;
                    if let Some(old) = selection.active_id.filter(|id| *id != target.id()) {
                        let old = clip_index::lookup(c, old).await?;
                        pages += clip_index::drop_index(c, old).await?;
                    }
                    if !selection.legacy_resolved
                        || selection.legacy_owner.is_some()
                            && selection.legacy_owner == selection.active_id
                    {
                        pages +=
                            clip_index::reclaim_legacy(c, target.model.embedding_size()).await?;
                    }
                    sqlx::query("UPDATE clip_selection SET freed_pages=?")
                        .bind(pages)
                        .execute(&mut *c)
                        .await?;
                }
                tasks::finish_if(c, &id, &[status::RUNNING], status::COMPLETED).await
            })
        })?;
        if activated {
            return Ok(());
        }
        if stopped(s) {
            return pause_if_requested(s, task);
        }
        if failed {
            return Err(TaskError::Failed(
                "Some sources could not be embedded. Check Tasks for details and retry the build."
                    .into(),
            ));
        }
        // The coverage check saw an import or scene edit. Scan again so
        // changes behind the previous scan cursor are covered before activation.
    }
}

/// An unmounted drive leaves its folder absent or empty, so a file only counts
/// as deleted when the nearest existing folder above it has entries.
fn media_folder_available(ctx: &Context, path: &Path) -> bool {
    let path = resolve_path_safe(path);
    let dirs = ctx.settings.general.resolved_media_dirs();
    path.ancestors()
        .skip(1)
        .take_while(|dir| dirs.iter().any(|(base, _)| is_within(dir, base)))
        .find(|dir| dir.is_dir())
        .and_then(|dir| std::fs::read_dir(dir).ok())
        .is_some_and(|mut entries| entries.next().is_some())
}

fn save_failure(s: &mut Session, task: &str, path: &str, reason: &str) -> Result<(), TaskError> {
    let (id, path, reason) = (task.to_owned(), path.to_owned(), reason.to_owned());
    s.run(move |c| {
        Box::pin(async move { clip_index::build_failure(c, &id, &path, &reason).await })
    })?;
    Ok(())
}

fn pause_if_requested(s: &mut Session, task: &str) -> Result<(), TaskError> {
    let id = task.to_owned();
    s.run(move |c| Box::pin(async move {
        sqlx::query("UPDATE processingtask SET status='paused',finished_at=NULL WHERE id=? AND status='pausing'")
            .bind(id).execute(c).await?;
        Ok(())
    }))?;
    Ok(())
}
