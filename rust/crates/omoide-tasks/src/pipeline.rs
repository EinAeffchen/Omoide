//! `app/tasks/pipeline.py` and `run_media_processing_and_chain`: the
//! chain the scheduler and the scan endpoint start,
//! `clean_missing_files → scan → process_media → (cluster_persons) →
//! (convert_videos)`. Each step gets its own `processingtask` row.

use crate::maintenance::clean_missing_files;
use crate::media_processing::{TaskError, run_media_processing};
use crate::processor::Context;
use crate::registry::Registry;
use crate::scan::run_scan;
use crate::session::Session;
use crate::state::clear_task_progress;
use omoide_config::VideoConversionMode;
use omoide_db::repo::tasks::{self, status};

/// A task function a chain step runs (`fn(task_id)` in Python).
pub type TaskFn<'a> = &'a (dyn Fn(&mut Session, &Context, &str) + Sync);

/// The steps after media processing, filled in once their tasks are
/// ported (P3-8 clustering, P3-9 conversion). A missing step is skipped
/// with a warning and gets no task row.
#[derive(Clone, Copy, Default)]
pub struct Followups<'a> {
    pub cluster_persons: Option<TaskFn<'a>>,
    pub convert_videos: Option<TaskFn<'a>>,
}

impl Followups<'static> {
    /// Every follow-up step, as the scheduler and the scan endpoint run
    /// the chain.
    pub fn ported() -> Followups<'static> {
        Followups {
            cluster_persons: Some(&crate::person_clustering::cluster_persons),
            convert_videos: Some(&crate::conversion::convert_videos),
        }
    }
}

fn new_task(s: &mut Session, task_type: &'static str) -> Result<String, TaskError> {
    Ok(s.run(move |c| Box::pin(async move { tasks::create(c, task_type).await }))?)
}

fn completed(s: &mut Session, task_id: &str) -> Result<bool, TaskError> {
    let id = task_id.to_string();
    Ok(
        s.run(move |c| Box::pin(async move { tasks::status(c, &id).await }))?
            .as_deref()
            == Some(status::COMPLETED),
    )
}

/// `_run_task_guarded`'s failure handling: ordinary tasks fail; saved processor
/// runs retain a paused continuation and expose the error in task failures.
pub fn mark_crashed(s: &mut Session, task_id: &str, error: &TaskError) {
    tracing::error!("Background task {task_id} crashed with an unhandled exception: {error}");
    let id = task_id.to_string();
    let result = s.fresh(move |c| {
        Box::pin(async move {
            omoide_db::repo::processor_runs::ensure(&mut *c).await?;
            if omoide_db::repo::processor_runs::get(&mut *c, &id).await?.is_some() {
                // Retain the queue on load/DB errors or panics, including while
                // a pause is being acknowledged. Cancelled work stays cancelled.
                sqlx::query("UPDATE processingtask SET status = 'paused', finished_at = NULL WHERE id = ? AND status IN ('pending', 'running', 'pausing')")
                    .bind(&id).execute(c).await?;
                return Ok(true);
            }
            tasks::finish_if(c, &id, &[status::PENDING, status::RUNNING], status::FAILED).await?;
            Ok(false)
        })
    });
    let saved_run = result.as_ref().is_ok_and(|saved| *saved);
    if let Err(e) = result {
        tracing::error!("Could not mark crashed task {task_id} as failed: {e}");
    }
    clear_task_progress(task_id);
    if saved_run {
        crate::state::record_task_failure(task_id, "Processor run", &error.to_string());
    }
}

/// `run_cleanup_and_chain(task_id)`: the cleanup (when `auto_clean_on_scan`
/// is on), then a new scan task and the rest of the chain. A crashed step
/// is marked failed and ends the chain (Python's exception propagates).
pub fn run_cleanup_and_chain(
    s: &mut Session,
    ctx: &Context,
    registry: &Registry,
    followups: Followups<'_>,
    task_id: &str,
) -> Result<(), TaskError> {
    if ctx.settings.scan.auto_clean_on_scan {
        if let Err(e) = clean_missing_files(s, ctx, task_id) {
            mark_crashed(s, task_id, &e);
            return Err(e);
        }
    } else {
        // F115: Python leaves the cleanup task pending forever, which
        // makes the scheduler skip its runs for six hours.
        let id = task_id.to_string();
        s.run(move |c| {
            Box::pin(async move {
                tasks::finish_if(c, &id, &[status::PENDING], status::COMPLETED).await
            })
        })?;
    }
    if !completed(s, task_id)? {
        return Ok(());
    }
    tracing::info!("Cleanup task finished, starting scan task.");
    let next = new_task(s, "scan")?;
    run_scan_and_chain(s, ctx, registry, followups, &next)
}

/// `run_scan_and_chain(task_id)`: the scan, then media processing.
pub fn run_scan_and_chain(
    s: &mut Session,
    ctx: &Context,
    registry: &Registry,
    followups: Followups<'_>,
    task_id: &str,
) -> Result<(), TaskError> {
    if let Err(e) = run_scan(s, ctx, task_id) {
        mark_crashed(s, task_id, &e);
        return Err(e);
    }
    if !completed(s, task_id)? {
        return Ok(());
    }
    tracing::info!("Scan task finished, starting media processing task.");
    let next = new_task(s, "process_media")?;
    run_media_processing_and_chain(s, ctx, registry, followups, &next)
}

/// `run_media_processing_and_chain(task_id)`: media processing, then
/// person clustering (`enable_people` and `auto_cluster_on_scan`) and the
/// conversion of unplayable videos (`video.auto_convert` not off).
pub fn run_media_processing_and_chain(
    s: &mut Session,
    ctx: &Context,
    registry: &Registry,
    followups: Followups<'_>,
    task_id: &str,
) -> Result<(), TaskError> {
    if !run_media_processing(s, ctx, registry, task_id) {
        return Ok(());
    }
    tracing::info!("Media processing finished.");
    let st = &ctx.settings;
    if st.general.enable_people && st.scan.auto_cluster_on_scan {
        match followups.cluster_persons {
            Some(run) => {
                tracing::info!("Starting Person Clustering...");
                let next = new_task(s, "cluster_persons")?;
                run(s, ctx, &next);
            }
            None => tracing::warn!("Person clustering is not available yet; skipped."),
        }
    }
    if st.video.auto_convert != VideoConversionMode::Off {
        match followups.convert_videos {
            Some(run) => {
                let mode = serde_json::to_value(st.video.auto_convert)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .unwrap_or_default();
                tracing::info!("Converting unplayable videos ({mode})...");
                let next = new_task(s, "convert_videos")?;
                run(s, ctx, &next);
            }
            None => tracing::warn!("Video conversion is not available yet; skipped."),
        }
    }
    tracing::info!("Task chain completed");
    Ok(())
}
