//! The `auto_tag_custom` task (`app/tasks/auto_tagging.py`): applies newly
//! added custom tags to every present media with embeddings, with the same
//! detector as imports (restricted to the new tags).

use crate::concurrency::heavy_writer;
use crate::media_processing::TaskError;
use crate::processor::Context;
use crate::processors::{AutoTagger, apply_tag_predictions};
use crate::session::Session;
use crate::state::{
    clear_task_progress, record_task_failure, set_task_progress, set_task_progress_extras,
};
use omoide_db::repo::media::fetch_embedded_after;
use omoide_db::repo::tasks::{self, status};
use omoide_ml::tagging::sanitize_custom_tag_list;
use serde_json::{Map, Value};

/// The task type of the `processingtask` row.
pub const TASK_TYPE: &str = "auto_tag_custom";

const BATCH: i64 = 100;

/// `COUNT_CUSTOM_AUTOTAG_MEDIA_SQL`: the media the task would tag.
pub async fn count_media(c: &mut sqlx::SqliteConnection) -> sqlx::Result<i64> {
    let condition = omoide_db::clip_index::tagging_condition(c).await?;
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT count(*) FROM media WHERE media.missing_since IS NULL AND {condition}"
    )))
    .fetch_one(c)
    .await
}

/// `_is_cancelled`: a missing task counts as cancelled.
fn is_cancelled(s: &Session, task_id: &str) -> bool {
    let id = task_id.to_string();
    match s.fresh(move |c| Box::pin(async move { tasks::status(c, &id).await })) {
        Ok(Some(st)) => st == status::CANCELLED,
        Ok(None) => true,
        Err(_) => false,
    }
}

/// `_run_queued_custom_auto_tagging`: waits for the heavy-write lock (a
/// cancel while waiting ends it without running), then runs the task.
pub fn run_queued(
    s: &mut Session,
    ctx: &Context,
    task_id: &str,
    tags: &[String],
) -> Result<(), TaskError> {
    let Some(_lock) = heavy_writer(TASK_TYPE, || is_cancelled(s, task_id)) else {
        return Ok(());
    };
    if is_cancelled(s, task_id) {
        return Ok(());
    }
    run_custom_auto_tagging(s, ctx, task_id, tags)
}

/// `run_custom_auto_tagging(task_id, tags)`: a failing media is recorded
/// and skipped; progress is committed after every media.
pub fn run_custom_auto_tagging(
    s: &mut Session,
    ctx: &Context,
    task_id: &str,
    tags: &[String],
) -> Result<(), TaskError> {
    let tags = sanitize_custom_tag_list(tags);
    if is_cancelled(s, task_id) {
        return Ok(());
    }
    let id = task_id.to_string();
    let total = s.run(move |c| {
        Box::pin(async move {
            if !tasks::start(&mut *c, &id, true).await? {
                return Ok(None);
            }
            let total = count_media(&mut *c).await?;
            tasks::set_total(c, &id, total).await?;
            Ok(Some(total))
        })
    })?;
    let Some(total) = total else {
        return Ok(());
    };
    let mut extras = Map::new();
    extras.insert("tags".into(), Value::from(tags.len()));
    set_task_progress_extras(task_id, None, Some("preparing"), extras);
    let mut tagger = if !tags.is_empty() && total > 0 {
        Some(AutoTagger::with_tags(ctx, s, &tags).map_err(|e| TaskError::Failed(e.to_string()))?)
    } else {
        None
    };
    let mut after = 0i64;
    let mut processed = 0i64;
    let mut cancelled = false;
    while let Some(tagger) = tagger.as_mut() {
        let batch =
            s.run(move |c| Box::pin(async move { fetch_embedded_after(c, after, BATCH).await }))?;
        if batch.is_empty() {
            break;
        }
        for media in &batch {
            if is_cancelled(s, task_id) {
                cancelled = true;
                break;
            }
            after = media.id;
            set_task_progress(task_id, Some(&media.path), Some("tagging"));
            let outcome = tagger.predict_media(ctx, media, s).and_then(|predictions| {
                if predictions.is_empty() {
                    return Err(crate::processor::ProcessorError::Other(
                        "No usable tag features for this media".into(),
                    ));
                }
                apply_tag_predictions(ctx, s, media.id, &predictions)
            });
            if let Err(e) = outcome {
                record_task_failure(task_id, &media.path, &e.to_string());
            }
            processed += 1;
            let id = task_id.to_string();
            s.run(move |c| {
                Box::pin(async move { tasks::set_counts(c, &id, total, processed).await })
            })?;
        }
        if cancelled {
            break;
        }
    }
    let id = task_id.to_string();
    s.run(move |c| {
        Box::pin(async move {
            let current = tasks::status(&mut *c, &id).await?;
            let final_status = if !cancelled && current.as_deref() != Some(status::CANCELLED) {
                status::COMPLETED
            } else {
                status::CANCELLED
            };
            tasks::finish(c, &id, final_status).await
        })
    })?;
    clear_task_progress(task_id);
    Ok(())
}
