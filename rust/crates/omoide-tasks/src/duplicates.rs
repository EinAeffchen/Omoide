//! The `find_duplicates` task (`app/tasks/duplicates.py`) with
//! `generate_hashes` (`app/tasks/hashes.py`) and the `DuplicateProcessor`
//! (`app/processors/duplicates.py`).
//!
//! Missing perceptual hashes are generated first. Then media sharing a
//! hash form groups (images and videos apart, ignored pairs split), and
//! videos whose hashes differ by at most `threshold` bits are grouped too.
//! Videos are only linked when they have the same length.
//! With `duplicate_auto_handling` other than `keep`, every group keeps one
//! media by `duplicate_auto_keep_rule` and removes, blacklists or deletes
//! the others instead of being stored.

use crate::concurrency::heavy_writer;
use crate::media_processing::{TaskError, delete_record, is_task_cancelled};
use crate::processor::Context;
use crate::session::Session;
use chrono::NaiveDateTime;
use indexmap::IndexMap;
use omoide_config::{DuplicateHandlingRule, DuplicateKeepRule};
use omoide_db::repo::duplicates::{self as repo, DuplicateCandidate};
use omoide_db::repo::tasks::{self, status};
use omoide_db::repo::{parse_sa_datetime, utc_now};
use omoide_media::decode::open_image;
use omoide_media::video::video_perceptual_hash;
use omoide_ml::phash::phash_image;
use std::collections::HashSet;
use std::path::Path;

/// `generate_hashes`' batch size.
const HASH_BATCH: i64 = 10;

/// How far, in seconds, the lengths of two copies of a video may differ. Not
/// zero: GIF conversion and containers round the length a little.
const LENGTH_TOLERANCE: f64 = 0.5;

fn same_length(a: f64, b: f64) -> bool {
    (a - b).abs() <= LENGTH_TOLERANCE
}

/// `imagehash.hex_to_hash`: the bits of a hex string as a
/// `sqrt(4·len)`-wide matrix (flattened). `None` where Python raises
/// (not hex, or rows of unequal length).
pub fn hex_to_hash(hex: &str) -> Option<Vec<bool>> {
    if hex.is_empty() || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let hash_size = ((hex.len() * 4) as f64).sqrt() as usize;
    let mut bits: Vec<bool> = hex
        .chars()
        .flat_map(|c| {
            let v = c.to_digit(16).unwrap_or(0);
            (0..4).rev().map(move |i| v >> i & 1 == 1)
        })
        .skip_while(|b| !b)
        .collect();
    let width = hash_size * hash_size;
    if bits.len() < width {
        let mut padded = vec![false; width - bits.len()];
        padded.append(&mut bits);
        bits = padded;
    }
    if hash_size == 0 || !bits.len().is_multiple_of(hash_size) {
        return None;
    }
    Some(bits)
}

/// `hash_a - hash_b`: differing bits; `None` for hashes of different size
/// (Python's `TypeError`, skipped).
pub fn hamming(a: &[bool], b: &[bool]) -> Option<usize> {
    (a.len() == b.len()).then(|| a.iter().zip(b).filter(|(x, y)| x != y).count())
}

/// Components of `ids` (in order) under `linked`: every pair of members is
/// linked through a chain. Groups come in the order of their first member,
/// members in input order; singletons are dropped.
fn components(ids: &[i64], mut linked: impl FnMut(usize, usize) -> bool) -> Vec<Vec<i64>> {
    let mut parent: Vec<usize> = (0..ids.len()).collect();
    fn find(parent: &mut [usize], i: usize) -> usize {
        let mut r = i;
        while parent[r] != r {
            r = parent[r];
        }
        let mut j = i;
        while parent[j] != r {
            let next = parent[j];
            parent[j] = r;
            j = next;
        }
        r
    }
    for i in 0..ids.len() {
        for j in i + 1..ids.len() {
            if linked(i, j) {
                let (ri, rj) = (find(&mut parent, i), find(&mut parent, j));
                if ri != rj {
                    parent[rj] = ri;
                }
            }
        }
    }
    let mut groups: IndexMap<usize, Vec<i64>> = IndexMap::new();
    for (i, id) in ids.iter().enumerate() {
        let root = find(&mut parent, i);
        groups.entry(root).or_default().push(*id);
    }
    groups.into_values().filter(|g| g.len() > 1).collect()
}

fn pair_key(a: i64, b: i64) -> (i64, i64) {
    if a <= b { (a, b) } else { (b, a) }
}

/// `_media_timestamp`: `created_at`, else `inserted_at`, else the minimum.
fn media_timestamp(m: &DuplicateCandidate) -> NaiveDateTime {
    [m.created_at.as_deref(), m.inserted_at.as_deref()]
        .into_iter()
        .flatten()
        .find_map(parse_sa_datetime)
        .unwrap_or(NaiveDateTime::MIN)
}

/// `_select_master_media`: the media the keep rule keeps (ties: by id).
pub fn select_master(
    items: &[DuplicateCandidate],
    rule: DuplicateKeepRule,
) -> Option<&DuplicateCandidate> {
    let res = |m: &DuplicateCandidate| m.width.unwrap_or(0) * m.height.unwrap_or(0);
    let size = |m: &DuplicateCandidate| m.size.unwrap_or(0);
    let it = items.iter();
    match rule {
        DuplicateKeepRule::Biggest => it.max_by_key(|m| (size(m), m.id)),
        DuplicateKeepRule::Smallest => it.min_by_key(|m| (size(m), m.id)),
        DuplicateKeepRule::HighestRes => it.max_by_key(|m| (res(m), m.id)),
        DuplicateKeepRule::LowestRes => it.min_by_key(|m| (res(m), m.id)),
        DuplicateKeepRule::Newest => it.max_by_key(|m| (media_timestamp(m), m.id)),
        DuplicateKeepRule::Oldest => it.min_by_key(|m| (media_timestamp(m), m.id)),
    }
}

/// `delete_file`: the record (`delete_record`), then the original file
/// and its thumbnail. `Ok(false)` without changes when the file is not in
/// a writable media dir (Python's 403).
pub fn delete_file(
    ctx: &Context,
    s: &mut Session,
    m: &DuplicateCandidate,
) -> Result<bool, TaskError> {
    let original = Path::new(&m.path);
    if let Err(e) = ctx.settings.general.ensure_media_path_writable(original) {
        tracing::warn!(
            "Skip deleting duplicate id={} because path is read-only: {e}",
            m.id
        );
        return Ok(false);
    }
    let id = m.id;
    let thumb: Option<String> = s.run(move |c| {
        Box::pin(async move {
            sqlx::query_scalar::<_, Option<String>>("SELECT thumbnail_path FROM media WHERE id = ?")
                .bind(id)
                .fetch_optional(c)
                .await
                .map(Option::flatten)
        })
    })?;
    delete_record(ctx, s, id)?;
    for path in [
        original.to_path_buf(),
        ctx.thumb_dir()
            .join(thumb.unwrap_or_else(|| format!("{id}.jpg"))),
    ] {
        if let Err(e) = std::fs::remove_file(&path)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!("Failed to delete {}: {e}", path.display());
        }
    }
    Ok(true)
}

/// `_auto_resolve_media_items`: keeps the master, applies the handling
/// rule to the others (in the given order).
fn auto_resolve(
    ctx: &Context,
    s: &mut Session,
    items: &[DuplicateCandidate],
) -> Result<(), TaskError> {
    let rules = &ctx.settings.duplicates;
    if rules.duplicate_auto_handling == DuplicateHandlingRule::Keep {
        return Ok(());
    }
    let mut unique: IndexMap<i64, &DuplicateCandidate> = IndexMap::new();
    for m in items {
        unique.insert(m.id, m);
    }
    if unique.len() <= 1 {
        return Ok(());
    }
    let list: Vec<DuplicateCandidate> = unique.values().map(|m| (*m).clone()).collect();
    let Some(master) = select_master(&list, rules.duplicate_auto_keep_rule).map(|m| m.id) else {
        return Ok(());
    };
    let mut processed = 0;
    for m in list.iter().filter(|m| m.id != master) {
        match rules.duplicate_auto_handling {
            DuplicateHandlingRule::Remove => {
                tracing::info!("Auto-removing duplicate record id={} path={}", m.id, m.path);
                delete_record(ctx, s, m.id)?;
            }
            DuplicateHandlingRule::Blacklist => {
                if !m.path.is_empty() {
                    let path = m.path.clone();
                    s.run(move |c| Box::pin(async move { repo::blacklist(c, &path).await }))?;
                }
                tracing::info!(
                    "Auto-blacklisting duplicate record id={} path={}",
                    m.id,
                    m.path
                );
                delete_record(ctx, s, m.id)?;
            }
            DuplicateHandlingRule::Delete => {
                tracing::info!("Auto-deleting duplicate file id={} path={}", m.id, m.path);
                delete_file(ctx, s, m)?;
            }
            DuplicateHandlingRule::Keep => {}
        }
        processed += 1;
    }
    tracing::info!(
        "Duplicate auto-handling applied (kept id={master}, processed={processed} others)"
    );
    Ok(())
}

/// `_create_or_update_group` in its own transaction.
fn store_group(s: &mut Session, ids: Vec<i64>) -> Result<(), TaskError> {
    let now = utc_now();
    s.tx(move |c| Box::pin(async move { repo::create_or_update_group(c, &ids, &now).await }))?;
    Ok(())
}

/// Stores a group (`keep`) or resolves it.
fn handle_group(
    ctx: &Context,
    s: &mut Session,
    items: Vec<DuplicateCandidate>,
) -> Result<(), TaskError> {
    if ctx.settings.duplicates.duplicate_auto_handling == DuplicateHandlingRule::Keep {
        store_group(s, items.iter().map(|m| m.id).collect())
    } else {
        auto_resolve(ctx, s, &items)
    }
}

/// `generate_hashes`' hash of one media: video or image by suffix; `""`
/// (the failure marker) when it cannot be made.
fn hash_media(ctx: &Context, path: &str, duration: Option<f64>) -> String {
    let p = Path::new(path);
    let hash = if ctx.is_video_path(p) {
        if !p.exists() {
            tracing::warn!("Video path does not exist for hashing: {path}");
            None
        } else {
            ctx.ffmpeg
                .as_deref()
                .and_then(|ffmpeg| video_perceptual_hash(ffmpeg, p, duration))
        }
    } else {
        match open_image(p).and_then(|o| o.decode()) {
            Ok(img) => Some(phash_image(&img)),
            Err(e) => {
                tracing::warn!("Failed to generate perceptual hash for {path}: {e}");
                None
            }
        }
    };
    hash.unwrap_or_default()
}

/// `generate_hashes(task_id)`: hashes every media without one, in batches
/// of 10 (a failure stores `""`). The caller holds the heavy-write lock
/// (Python takes its reentrant lock again). Returns `false` when the task
/// was cancelled (the current batch is discarded).
pub fn generate_hashes(
    s: &mut Session,
    ctx: &Context,
    task_id: Option<&str>,
) -> Result<bool, TaskError> {
    if let Some(id) = task_id {
        let id = id.to_string();
        s.run(move |c| {
            Box::pin(async move {
                let total = repo::count_unhashed(&mut *c).await?;
                tasks::set_counts(c, &id, total, 0).await
            })
        })?;
    }
    let mut processed = 0i64;
    loop {
        let batch = s.run(|c| {
            Box::pin(async move {
                let rows = repo::unhashed_batch(&mut *c, HASH_BATCH).await?;
                let mut out = Vec::with_capacity(rows.len());
                for (id, path) in rows {
                    let duration: Option<f64> =
                        sqlx::query_scalar("SELECT duration FROM media WHERE id = ?")
                            .bind(id)
                            .fetch_one(&mut *c)
                            .await?;
                    out.push((id, path, duration));
                }
                Ok(out)
            })
        })?;
        if batch.is_empty() {
            tracing::info!("No more media to hash. Task complete.");
            break;
        }
        let mut hashes = Vec::with_capacity(batch.len());
        for (id, path, duration) in &batch {
            if let Some(t) = task_id
                && is_task_cancelled(s, t)
            {
                tracing::warn!("Task {t} was cancelled. Aborting.");
                return Ok(false);
            }
            hashes.push((*id, hash_media(ctx, path, *duration)));
        }
        let successful = hashes.iter().filter(|(_, h)| !h.is_empty()).count() as i64;
        let count = hashes.len();
        s.tx(move |c| {
            Box::pin(async move {
                for (id, h) in &hashes {
                    repo::set_phash(&mut *c, *id, h).await?;
                }
                Ok(())
            })
        })?;
        tracing::info!("Committed batch of {count} hashes.");
        if let Some(id) = task_id {
            processed += successful;
            let id = id.to_string();
            s.run(move |c| {
                Box::pin(async move {
                    let remaining = repo::count_unhashed(&mut *c).await?;
                    tasks::set_counts(c, &id, processed + remaining, processed).await
                })
            })?;
        }
    }
    Ok(true)
}

/// Progress write + cancellation check of the processor.
fn progress(s: &mut Session, task_id: &str, processed: i64, total: i64) -> Result<bool, TaskError> {
    let id = task_id.to_string();
    let st = s.run(move |c| {
        Box::pin(async move {
            tasks::set_counts(&mut *c, &id, total, processed).await?;
            tasks::status(c, &id).await
        })
    })?;
    Ok(st.as_deref() == Some(status::CANCELLED))
}

fn set_status(s: &mut Session, task_id: &str, st: &'static str) -> Result<(), TaskError> {
    let id = task_id.to_string();
    s.run(move |c| {
        Box::pin(async move {
            let now = omoide_db::repo::utc_now();
            let finished = (st == status::COMPLETED || st == status::FAILED).then(|| now.clone());
            sqlx::query(
                "UPDATE processingtask SET status = ?, started_at = ?, \
                 finished_at = COALESCE(?, finished_at) WHERE id = ? AND status != 'cancelled'",
            )
            .bind(st)
            .bind(&now)
            .bind(finished)
            .bind(&id)
            .execute(c)
            .await
            .map(|_| ())
        })
    })?;
    Ok(())
}

/// `DuplicateProcessor.process`: the grouping passes. Returns early (task
/// left cancelled) when cancelled.
fn find_groups(
    s: &mut Session,
    ctx: &Context,
    task_id: &str,
    threshold: i64,
) -> Result<(), TaskError> {
    // Groups stored before lengths were compared; the passes below group
    // what belongs together again.
    s.tx(|c| Box::pin(repo::empty_mixed_length_groups(c, LENGTH_TOLERANCE)))?;
    let ignored: HashSet<(i64, i64)> = s
        .run(|c| Box::pin(repo::ignored_pairs(c)))?
        .into_iter()
        .collect();
    let hashes = s.run(|c| Box::pin(repo::repeated_hashes(c)))?;
    let (mut processed, mut total) = (0i64, hashes.len() as i64);
    if total > 0 && progress(s, task_id, processed, total)? {
        tracing::info!(
            "Duplicate detection task {task_id} cancelled before processing identical hashes"
        );
        return Ok(());
    }
    for phash in &hashes {
        let h = phash.clone();
        let items = s.run(move |c| Box::pin(async move { repo::media_with_hash(c, &h).await }))?;
        let by_kind = |video: bool| -> (Vec<i64>, Vec<f64>) {
            items
                .iter()
                .filter(|m| m.duration.is_some() == video)
                .map(|m| (m.id, m.duration.unwrap_or_default()))
                .unzip()
        };
        for (ids, lengths) in [by_kind(false), by_kind(true)] {
            let groups = components(&ids, |i, j| {
                same_length(lengths[i], lengths[j]) && !ignored.contains(&pair_key(ids[i], ids[j]))
            });
            for group in groups {
                let members: Vec<DuplicateCandidate> = group
                    .iter()
                    .filter_map(|id| items.iter().find(|m| m.id == *id).cloned())
                    .collect();
                handle_group(ctx, s, members)?;
            }
        }
        processed += 1;
        if progress(s, task_id, processed, total)? {
            tracing::info!(
                "Duplicate detection task {task_id} cancelled while processing identical hash {phash}"
            );
            return Ok(());
        }
    }
    tracing::info!(
        "Completed grouping {} sets of identical media hashes.",
        hashes.len()
    );

    let mut near_groups = 0;
    if threshold > 0 {
        let videos: Vec<(i64, Vec<bool>, f64)> = s
            .run(|c| Box::pin(repo::video_hashes(c)))?
            .into_iter()
            .filter_map(|(id, h, length)| hex_to_hash(&h).map(|bits| (id, bits, length)))
            .collect();
        if videos.len() > 1 {
            let before = processed;
            total += videos.len() as i64;
            if progress(s, task_id, processed, total)? {
                tracing::info!(
                    "Duplicate detection task {task_id} cancelled before near-duplicate video analysis"
                );
                return Ok(());
            }
            let ids: Vec<i64> = videos.iter().map(|(id, ..)| *id).collect();
            // Python checks the cancel after each row of the pair loop.
            let mut links: Vec<Vec<usize>> = vec![Vec::new(); videos.len()];
            for i in 0..videos.len() {
                for j in i + 1..videos.len() {
                    let close = same_length(videos[i].2, videos[j].2)
                        && hamming(&videos[i].1, &videos[j].1)
                            .is_some_and(|d| d as i64 <= threshold);
                    if close && !ignored.contains(&pair_key(ids[i], ids[j])) {
                        links[i].push(j);
                    }
                }
                processed = before + i as i64 + 1;
                if progress(s, task_id, processed, total)? {
                    tracing::info!(
                        "Duplicate detection task {task_id} cancelled while analysing near-duplicate video {}",
                        ids[i]
                    );
                    return Ok(());
                }
            }
            let groups = components(&ids, |i, j| links[i].contains(&j));
            for group in groups {
                if ctx.settings.duplicates.duplicate_auto_handling == DuplicateHandlingRule::Keep {
                    store_group(s, group)?;
                } else {
                    let items = s.run(move |c| {
                        Box::pin(async move { repo::media_by_ids(c, &group).await })
                    })?;
                    if items.len() > 1 {
                        auto_resolve(ctx, s, &items)?;
                    }
                }
                near_groups += 1;
            }
        }
    }
    tracing::info!(
        "Identified {near_groups} near-duplicate video groups using threshold {threshold}"
    );
    if total > 0 {
        progress(s, task_id, processed, total)?;
    }
    set_status(s, task_id, status::COMPLETED)?;
    tracing::info!("pHash duplicate detection task finished.");
    Ok(())
}

/// `run_duplicate_detection(task_id, threshold)`.
///
/// Fix F125: a cancel while hashes are generated ends the task (Python
/// goes on with the grouping and sets the task back to running); a cancel
/// while waiting for the lock ends it without writing (F113's rule).
pub fn run_duplicate_detection(
    s: &mut Session,
    ctx: &Context,
    task_id: &str,
    threshold: i64,
) -> Result<(), TaskError> {
    let id = task_id.to_string();
    if !s.run(move |c| Box::pin(async move { tasks::start(c, &id, false).await }))? {
        return Ok(());
    }
    {
        let Some(_lock) = heavy_writer("find_duplicates", || is_task_cancelled(s, task_id)) else {
            let id = task_id.to_string();
            s.run(move |c| {
                Box::pin(async move { tasks::finish(c, &id, status::CANCELLED).await })
            })?;
            return Ok(());
        };
        if !generate_hashes(s, ctx, Some(task_id))? {
            return Ok(());
        }
        set_status(s, task_id, status::RUNNING)?;
        tracing::info!("Starting pHash duplicate detection task {task_id}");
        // The processor's own failures end the task as failed (Python
        // catches them inside `process`).
        if let Err(e) = find_groups(s, ctx, task_id, threshold) {
            tracing::error!("Duplicate detection task {task_id} failed: {e}");
            set_status(s, task_id, status::FAILED)?;
        }
    }
    let removed = s.tx(|c| Box::pin(repo::remove_small_groups(c)))?;
    if removed > 0 {
        tracing::info!("Cleaned up {removed} empty duplicate groups");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_hashes_like_imagehash() {
        let a = hex_to_hash("ffff000000000000").unwrap();
        assert_eq!(a.len(), 64);
        assert_eq!(a.iter().filter(|b| **b).count(), 16);
        let b = hex_to_hash("ffff00000000000f").unwrap();
        assert_eq!(hamming(&a, &b), Some(4));
        assert_eq!(hex_to_hash("zz"), None);
        // 8 hex digits: 32 bits in rows of 5 -> ragged
        assert_eq!(hex_to_hash("12345678"), None);
        assert_eq!(hamming(&a, &hex_to_hash("f").unwrap()), None);
    }

    #[test]
    fn components_skip_ignored_pairs() {
        let ids = [1, 2, 3];
        let ignored: HashSet<(i64, i64)> = [(1, 2), (1, 3)].into_iter().collect();
        let groups = components(&ids, |i, j| !ignored.contains(&pair_key(ids[i], ids[j])));
        assert_eq!(groups, vec![vec![2, 3]]);
    }
}
