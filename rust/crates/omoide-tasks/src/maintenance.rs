//! `app/tasks/maintenance.py`: the `clean_missing_files` task.
//!
//! Flags media whose file is gone (`missing_since`), clears the flags of
//! media that came back, and, with `auto_cleanup_without_review`, deletes
//! media missing for longer than the grace period.

use crate::concurrency::heavy_writer;
use crate::media_processing::{TaskError, delete_record, is_task_cancelled};
use crate::processor::Context;
use crate::session::Session;
use chrono::{Duration, NaiveDateTime, Utc};
use omoide_db::repo::scan as repo;
use omoide_db::repo::tasks::{self, status};
use omoide_db::repo::{parse_sa_datetime, sa_datetime};
use std::path::Path;

const BATCH_SIZE: i64 = 200;

/// `Path(p).exists()` (an empty path is the current folder).
fn path_exists(p: &str) -> bool {
    if p.is_empty() {
        return Path::new(".").exists();
    }
    Path::new(p).exists()
}

/// What happens to a media whose file is gone.
#[derive(Debug, Clone, PartialEq)]
pub enum MissingAction {
    /// Flag it (`missing_since` kept or set to now, `missing_confirmed`
    /// reset).
    Flag {
        missing_since: String,
    },
    Delete,
}

/// The decision for a missing file at `now` (naive UTC). F114: Python
/// compares the stored (naive) `missing_since` with an aware cutoff,
/// which raises once a grace period is set; the port compares both as UTC.
pub fn missing_action(
    stored: Option<&str>,
    now: NaiveDateTime,
    auto_cleanup: bool,
    grace_hours: i64,
) -> MissingAction {
    let since_text = stored.map_or_else(|| sa_datetime(now), str::to_owned);
    if auto_cleanup {
        let grace = Duration::hours(grace_hours.max(0));
        let since = stored.and_then(parse_sa_datetime).unwrap_or(now);
        if grace.is_zero() || since <= now - grace {
            return MissingAction::Delete;
        }
    }
    MissingAction::Flag {
        missing_since: since_text,
    }
}

/// Counts of one cleanup run.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct CleanupCounts {
    pub processed: i64,
    pub flagged: i64,
    pub recovered: i64,
    pub auto_deleted: i64,
}

fn run<T>(
    s: &mut Session,
    f: impl for<'c> FnOnce(&'c mut sqlx::SqliteConnection) -> crate::session::DbFuture<'c, T>,
) -> Result<T, TaskError> {
    Ok(s.run(f)?)
}

/// `clean_missing_files(task_id)`. A database error is returned (the
/// caller marks the task failed).
pub fn clean_missing_files(
    s: &mut Session,
    ctx: &Context,
    task_id: &str,
) -> Result<Option<CleanupCounts>, TaskError> {
    let id = task_id.to_string();
    let found = run(s, move |c| {
        Box::pin(async move {
            if tasks::get(&mut *c, &id).await?.is_none() {
                return Ok(false);
            }
            tasks::start(&mut *c, &id, false).await?;
            let total = repo::count_media(&mut *c).await?;
            tasks::set_total(c, &id, total).await?;
            Ok(true)
        })
    })?;
    if !found {
        tracing::error!("Task {task_id} not found");
        return Ok(None);
    }
    let scan = &ctx.settings.scan;
    let mut counts = CleanupCounts::default();
    // F113: Python goes on without the lock when cancelled while waiting,
    // and never stops for a cancel; the port ends the task as cancelled.
    let Some(lock) = heavy_writer("clean_missing_files", || is_task_cancelled(s, task_id)) else {
        let id = task_id.to_string();
        run(s, move |c| {
            Box::pin(async move { tasks::finish(c, &id, status::CANCELLED).await })
        })?;
        return Ok(Some(counts));
    };
    let mut last_id = 0;
    let mut cancelled = false;
    loop {
        let batch = run(s, move |c| {
            Box::pin(async move { repo::presence_batch(c, last_id, BATCH_SIZE).await })
        })?;
        if batch.is_empty() {
            break;
        }
        for media in batch {
            last_id = media.id;
            counts.processed += 1;
            let id = media.id;
            if !path_exists(&media.path) {
                let now = Utc::now().naive_utc();
                match missing_action(
                    media.missing_since.as_deref(),
                    now,
                    scan.auto_cleanup_without_review,
                    scan.auto_cleanup_grace_hours,
                ) {
                    MissingAction::Delete => {
                        delete_record(ctx, s, id)?;
                        counts.auto_deleted += 1;
                    }
                    MissingAction::Flag { missing_since } => {
                        run(s, move |c| {
                            Box::pin(async move {
                                repo::set_missing(c, id, Some(&missing_since), false).await
                            })
                        })?;
                        counts.flagged += 1;
                    }
                }
            } else if media.missing_since.is_some() || media.missing_confirmed {
                run(s, move |c| {
                    Box::pin(async move { repo::set_missing(c, id, None, false).await })
                })?;
                counts.recovered += 1;
            }
        }
        let (id, processed) = (task_id.to_string(), counts.processed);
        run(s, move |c| {
            Box::pin(async move {
                sqlx::query("UPDATE processingtask SET processed = ? WHERE id = ?")
                    .bind(processed)
                    .bind(&id)
                    .execute(c)
                    .await
                    .map(|_| ())
            })
        })?;
        if is_task_cancelled(s, task_id) {
            cancelled = true;
            break;
        }
    }
    drop(lock);
    let st = if cancelled {
        status::CANCELLED
    } else {
        status::COMPLETED
    };
    let id = task_id.to_string();
    run(s, move |c| {
        Box::pin(async move { tasks::finish(c, &id, st).await })
    })?;
    tracing::info!(
        "Missing files cleanup processed={} flagged={} recovered={} auto_deleted={}",
        counts.processed,
        counts.flagged,
        counts.recovered,
        counts.auto_deleted
    );
    Ok(Some(counts))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(s: &str) -> NaiveDateTime {
        parse_sa_datetime(s).unwrap()
    }

    #[test]
    fn missing_decisions() {
        let now = t("2026-12-08 12:00:00");
        // newly missing: flagged now
        assert_eq!(
            missing_action(None, now, false, 72),
            MissingAction::Flag {
                missing_since: "2026-12-08 12:00:00.000000".into()
            }
        );
        // already flagged: kept
        let old = "2026-12-01 00:00:00.000000";
        assert_eq!(
            missing_action(Some(old), now, false, 72),
            MissingAction::Flag {
                missing_since: old.into()
            }
        );
        // auto cleanup: past the grace period (Python raises here, F114)
        assert_eq!(
            missing_action(Some(old), now, true, 72),
            MissingAction::Delete
        );
        let recent = "2026-12-08 11:00:00.000000";
        assert!(matches!(
            missing_action(Some(recent), now, true, 72),
            MissingAction::Flag { .. }
        ));
        // no grace: deleted at once, also when just found missing
        assert_eq!(missing_action(None, now, true, 0), MissingAction::Delete);
        assert_eq!(
            missing_action(Some(recent), now, true, -5),
            MissingAction::Delete
        );
        // a new flag with a grace period is never deleted in the same run
        assert!(matches!(
            missing_action(None, now, true, 1),
            MissingAction::Flag { .. }
        ));
    }
}
