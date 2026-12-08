//! `app/tasks/organize.py`: `build_events` (time clusters of the whole
//! library, rebuilt from scratch) and `geocode_places` (offline reverse
//! geocoding of EXIF GPS into city/country).
//!
//! Both follow F113's lock rule: a cancel while waiting for the heavy-write
//! lock ends the task as cancelled without touching anything (Python runs
//! the whole task anyway, without the lock, and `_start_task` overwrites the
//! cancel with `running`; F127).

use crate::concurrency::heavy_writer;
use crate::media_processing::{TaskError, is_task_cancelled};
use crate::processor::Context;
use crate::session::Session;
use crate::state::{clear_task_progress, set_task_progress};
use indexmap::IndexMap;
use omoide_db::repo::events::{self, EventRow, NewEvent};
use omoide_db::repo::tasks::{self, status};
use omoide_db::repo::{parse_sa_datetime, sa_datetime};
use omoide_ml::geocode::Geocoder;
use std::collections::HashSet;

pub const GEOCODE_BATCH: i64 = 500;
/// Python commits the rebuild every 50 created events.
const EVENT_COMMIT_EVERY: usize = 50;

/// `_finish_task`: the final status, unless the task was cancelled; the
/// finish time either way.
fn finish(s: &mut Session, task_id: &str, final_status: &'static str) -> Result<(), TaskError> {
    let id = task_id.to_string();
    s.run(move |c| {
        Box::pin(async move {
            let current = tasks::status(&mut *c, &id).await?;
            let st = if current.as_deref() == Some(status::CANCELLED) {
                status::CANCELLED
            } else {
                final_status
            };
            tasks::finish(c, &id, st).await
        })
    })?;
    Ok(())
}

fn start(s: &mut Session, task_id: &str) -> Result<bool, TaskError> {
    let id = task_id.to_string();
    let found = s.run(move |c| {
        Box::pin(async move {
            if tasks::get(&mut *c, &id).await?.is_none() {
                return Ok(false);
            }
            tasks::start(c, &id, true).await?;
            Ok(true)
        })
    })?;
    if !found {
        tracing::error!("Task {task_id} not found.");
    }
    Ok(found)
}

fn cancel_unlocked(s: &mut Session, task_id: &str) -> Result<(), TaskError> {
    let id = task_id.to_string();
    s.run(move |c| Box::pin(async move { tasks::finish(c, &id, status::CANCELLED).await }))?;
    clear_task_progress(task_id);
    Ok(())
}

/// `Counter.most_common`: by count, ties in first-seen order.
fn most_common<'a>(values: impl Iterator<Item = &'a str>) -> Vec<&'a str> {
    let mut counts: IndexMap<&str, usize> = IndexMap::new();
    for v in values {
        *counts.entry(v).or_default() += 1;
    }
    let mut items: Vec<(&str, usize)> = counts.into_iter().collect();
    items.sort_by_key(|&(_, n)| std::cmp::Reverse(n)); // stable
    items.into_iter().map(|(v, _)| v).collect()
}

/// `_event_title`: the two most common cities, else the most common
/// country.
pub fn event_title(cluster: &[EventRow]) -> Option<String> {
    let cities = most_common(cluster.iter().filter_map(|r| r.2.as_deref()));
    if !cities.is_empty() {
        return Some(
            cities
                .iter()
                .take(2)
                .copied()
                .collect::<Vec<_>>()
                .join(" · "),
        );
    }
    most_common(cluster.iter().filter_map(|r| r.3.as_deref()))
        .first()
        .map(|c| (*c).to_string())
}

/// `timedelta(hours=h)` in microseconds (rounded half to even, as
/// `timedelta` does).
fn gap_micros(hours: f64) -> i64 {
    (hours * 3_600_000_000.0).round_ties_even() as i64
}

/// Splits rows (by time) where consecutive `created_at`s are more than
/// `gap_us` apart.
pub fn split_by_gap(rows: Vec<EventRow>, gap_us: i64) -> Result<Vec<Vec<EventRow>>, TaskError> {
    let mut clusters = Vec::new();
    let mut current: Vec<EventRow> = Vec::new();
    let mut prev: Option<chrono::NaiveDateTime> = None;
    for row in rows {
        let taken = parse_sa_datetime(&row.1)
            .ok_or_else(|| TaskError::Failed(format!("Invalid isoformat string: '{}'", row.1)))?;
        if let Some(p) = prev
            && (taken - p).num_microseconds().is_none_or(|d| d > gap_us)
        {
            clusters.push(std::mem::take(&mut current));
        }
        current.push(row);
        prev = Some(taken);
    }
    if !current.is_empty() {
        clusters.push(current);
    }
    Ok(clusters)
}

/// The renamed event whose media overlap the cluster most (relative to the
/// smaller of the two), if more than half.
fn carried_title<'a>(
    cluster: &[EventRow],
    renamed: &'a [(String, HashSet<i64>)],
) -> Option<&'a str> {
    let ids: HashSet<i64> = cluster.iter().map(|r| r.0).collect();
    let mut best: Option<&str> = None;
    let mut best_ratio = 0.0f64;
    for (title, old) in renamed {
        let overlap = ids.intersection(old).count();
        if overlap == 0 {
            continue;
        }
        let ratio = overlap as f64 / ids.len().min(old.len()) as f64;
        if ratio > best_ratio {
            best_ratio = ratio;
            best = Some(title);
        }
    }
    best.filter(|_| best_ratio > 0.5)
}

fn new_event(
    cluster: &[EventRow],
    renamed: &[(String, HashSet<i64>)],
) -> Result<NewEvent, TaskError> {
    let stamp = |text: &str| {
        parse_sa_datetime(text)
            .map(sa_datetime)
            .ok_or_else(|| TaskError::Failed(format!("Invalid isoformat string: '{text}'")))
    };
    let (title, title_is_custom) = match carried_title(cluster, renamed) {
        Some(t) => (Some(t.to_string()), true),
        None => (event_title(cluster), false),
    };
    Ok(NewEvent {
        title,
        title_is_custom,
        start_at: stamp(&cluster[0].1)?,
        end_at: stamp(&cluster[cluster.len() - 1].1)?,
        cover_media_id: cluster[0].0,
        media: cluster.iter().map(|r| r.0).collect(),
    })
}

/// Writes one of Python's commit units: the wipe (first unit only), the
/// events created since the last commit and `processed`.
fn commit_events(
    s: &mut Session,
    task_id: &str,
    wipe: bool,
    batch: Vec<NewEvent>,
    processed: i64,
) -> Result<(), TaskError> {
    let id = task_id.to_string();
    s.tx(move |c| {
        Box::pin(async move {
            if wipe {
                events::delete_all(&mut *c).await?;
            }
            for e in &batch {
                events::insert_event(&mut *c, e).await?;
            }
            sqlx::query("UPDATE processingtask SET processed = ? WHERE id = ?")
                .bind(processed)
                .bind(&id)
                .execute(c)
                .await?;
            Ok(())
        })
    })?;
    Ok(())
}

/// `run_build_events(task_id)`.
pub fn run_build_events(s: &mut Session, ctx: &Context, task_id: &str) -> Result<(), TaskError> {
    let Some(_lock) = heavy_writer("build_events", || is_task_cancelled(s, task_id)) else {
        return cancel_unlocked(s, task_id);
    };
    if !start(s, task_id)? {
        return Ok(());
    }
    set_task_progress(task_id, None, Some("clustering"));
    let cfg = &ctx.settings.events;
    let rows = s.run(|c| Box::pin(async move { events::event_rows(c).await }))?;
    let total = rows.len();
    let id = task_id.to_string();
    s.run(move |c| Box::pin(async move { tasks::set_total(c, &id, total as i64).await }))?;
    let clusters = split_by_gap(rows, gap_micros(cfg.event_gap_hours))?;

    let renamed: Vec<(String, HashSet<i64>)> = if cfg.preserve_renamed_on_rebuild {
        s.run(|c| Box::pin(async move { events::renamed_events(c).await }))?
            .into_iter()
            .map(|(t, ids)| (t, ids.into_iter().collect()))
            .collect()
    } else {
        Vec::new()
    };

    let mut wipe = true;
    let mut batch = Vec::new();
    let (mut created, mut processed) = (0usize, 0i64);
    for cluster in &clusters {
        processed += cluster.len() as i64;
        if (cluster.len() as i64) < cfg.event_min_media {
            continue;
        }
        if is_task_cancelled(s, task_id) {
            tracing::info!("build_events cancelled.");
            break;
        }
        batch.push(new_event(cluster, &renamed)?);
        created += 1;
        if created.is_multiple_of(EVENT_COMMIT_EVERY) {
            commit_events(s, task_id, wipe, std::mem::take(&mut batch), processed)?;
            wipe = false;
        }
    }
    commit_events(s, task_id, wipe, batch, processed)?;
    tracing::info!("build_events: {created} events from {total} media.");
    finish(s, task_id, status::COMPLETED)?;
    clear_task_progress(task_id);
    Ok(())
}

/// `_fail_task`.
fn fail(s: &mut Session, task_id: &str, message: &str) -> Result<(), TaskError> {
    tracing::error!("{message}");
    let id = task_id.to_string();
    s.run(move |c| {
        Box::pin(async move {
            if tasks::get(&mut *c, &id).await?.is_some() {
                tasks::finish(c, &id, status::FAILED).await?;
            }
            Ok(())
        })
    })?;
    clear_task_progress(task_id);
    Ok(())
}

/// `run_geocode_places(task_id)`.
pub fn run_geocode_places(s: &mut Session, task_id: &str) -> Result<(), TaskError> {
    let geocoder = match Geocoder::shared() {
        Ok(g) => g,
        Err(e) => {
            return fail(
                s,
                task_id,
                &format!("reverse geocoding dataset unavailable: {e}"),
            );
        }
    };
    let Some(_lock) = heavy_writer("geocode_places", || is_task_cancelled(s, task_id)) else {
        return cancel_unlocked(s, task_id);
    };
    if !start(s, task_id)? {
        return Ok(());
    }
    set_task_progress(task_id, None, Some("geocoding"));
    let id = task_id.to_string();
    let total = s.run(move |c| {
        Box::pin(async move {
            let total = events::count_pending_places(&mut *c).await?;
            tasks::set_total(c, &id, total).await?;
            Ok(total)
        })
    })?;
    tracing::info!("geocode_places: {total} locations pending; loading dataset...");
    let mut processed = 0i64;
    loop {
        if is_task_cancelled(s, task_id) {
            tracing::info!("geocode_places cancelled.");
            break;
        }
        let batch =
            s.run(|c| Box::pin(async move { events::pending_places(c, GEOCODE_BATCH).await }))?;
        if batch.is_empty() {
            break;
        }
        let coords: Vec<(f64, f64)> = batch.iter().map(|&(_, lat, lon)| (lat, lon)).collect();
        let places: Vec<(i64, String, String)> = batch
            .iter()
            .zip(geocoder.search_many(&coords))
            .map(|(&(exif_id, _, _), p)| {
                let city = if p.name.is_empty() {
                    "Unknown"
                } else {
                    &p.name
                };
                (exif_id, city.to_string(), p.cc.clone())
            })
            .collect();
        processed += batch.len() as i64;
        let id = task_id.to_string();
        s.tx(move |c| {
            Box::pin(async move {
                for (exif_id, city, cc) in &places {
                    events::set_place(&mut *c, *exif_id, city, cc).await?;
                }
                sqlx::query("UPDATE processingtask SET processed = ? WHERE id = ?")
                    .bind(processed)
                    .bind(&id)
                    .execute(c)
                    .await?;
                Ok(())
            })
        })?;
        set_task_progress(
            task_id,
            Some(&format!("{processed}/{total} locations")),
            Some("geocoding"),
        );
    }
    tracing::info!("geocode_places: geocoded {processed} locations.");
    finish(s, task_id, status::COMPLETED)?;
    clear_task_progress(task_id);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: i64, at: &str, city: Option<&str>, cc: Option<&str>) -> EventRow {
        (id, at.into(), city.map(Into::into), cc.map(Into::into))
    }

    #[test]
    fn title_prefers_two_most_common_cities_in_first_seen_order() {
        let c = [
            row(1, "", Some("B"), Some("DE")),
            row(2, "", Some("A"), Some("FR")),
            row(3, "", Some("A"), None),
            row(4, "", Some("C"), None),
            row(5, "", Some("B"), None),
        ];
        assert_eq!(event_title(&c).as_deref(), Some("B · A"));
        let c = [
            row(1, "", None, Some("FR")),
            row(2, "", None, Some("DE")),
            row(3, "", None, Some("DE")),
        ];
        assert_eq!(event_title(&c).as_deref(), Some("DE"));
        assert_eq!(event_title(&[row(1, "", None, None)]), None);
    }

    #[test]
    fn splits_on_gaps_strictly_longer_than_the_setting() {
        let rows = vec![
            row(1, "2024-01-01 00:00:00.000000", None, None),
            row(2, "2024-01-01 06:00:00.000000", None, None),
            row(3, "2024-01-01 12:00:00.000001", None, None),
        ];
        let c = split_by_gap(rows, gap_micros(6.0)).unwrap();
        assert_eq!(c.iter().map(Vec::len).collect::<Vec<_>>(), vec![2, 1]);
    }
}
