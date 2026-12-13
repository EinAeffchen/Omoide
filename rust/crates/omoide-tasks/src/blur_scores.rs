//! The `compute_blur_scores` task (`app/tasks/blur.py`): a Laplacian score
//! for every media without one, from its thumbnail (or the original), on
//! the `L` image decoded at JPEG draft size and resized to ≤ 512 px. Its
//! scale differs from the blur processor's (no CLAHE, F67).

use crate::concurrency::heavy_writer;
use crate::media_processing::{TaskError, is_task_cancelled};
use crate::processor::Context;
use crate::scan::par_map;
use crate::session::Session;
use omoide_db::repo::tasks::{self, status};
use omoide_media::decode::open_image;
use omoide_ml::blur::{MAX_SIZE, task_score};
use omoide_ml::phash::pillow_convert_l;
use std::path::Path;

const BATCH: i64 = 200;
const WORKERS: usize = 4;

/// `_score_from_path`: `None` when the file can't be decoded.
pub fn score_from_path(path: &Path) -> Option<f64> {
    let size = (MAX_SIZE as u32, MAX_SIZE as u32);
    match open_image(path).and_then(|o| o.decode_draft_gray(size)) {
        Ok(img) => Some(f64::from(task_score(&pillow_convert_l(&img)))),
        Err(e) => {
            tracing::debug!("Failed to compute blur score for {}: {e}", path.display());
            None
        }
    }
}

/// `_score_media`: the thumbnail's score, else the original's, else -1.
pub fn score_media(thumb_dir: &Path, thumb: Option<&str>, original: &str) -> f64 {
    if let Some(rel) = thumb.filter(|t| !t.is_empty()) {
        let p = thumb_dir.join(rel);
        if p.exists()
            && let Some(score) = score_from_path(&p)
        {
            return score;
        }
    }
    if original.is_empty() || !Path::new(original).exists() {
        return -1.0;
    }
    score_from_path(Path::new(original)).unwrap_or(-1.0)
}

type Row = (i64, Option<String>, String);

/// `compute_blur_scores(task_id)`.
///
/// Fix F126: the task is marked running with its start time and gets its
/// finish time (Python leaves it `pending` until it sets `completed`, and
/// never records either time); a cancel while waiting for the lock ends it
/// without writing (F113's rule).
pub fn compute_blur_scores(s: &mut Session, ctx: &Context, task_id: &str) -> Result<(), TaskError> {
    let count = "SELECT COUNT(id) FROM media WHERE laplacian_score IS NULL";
    let id = task_id.to_string();
    let started = s.run(move |c| {
        Box::pin(async move {
            let total: i64 = sqlx::query_scalar(count).fetch_one(&mut *c).await?;
            if !tasks::start(&mut *c, &id, true).await? {
                return Ok(false);
            }
            tasks::set_counts(c, &id, total, 0).await?;
            Ok(true)
        })
    })?;
    if !started {
        return Ok(());
    }
    let Some(_lock) = heavy_writer("compute_blur_scores", || is_task_cancelled(s, task_id)) else {
        let id = task_id.to_string();
        s.run(move |c| Box::pin(async move { tasks::finish(c, &id, status::CANCELLED).await }))?;
        return Ok(());
    };
    let thumb_dir = ctx.thumb_dir();
    let mut processed = 0i64;
    loop {
        if is_task_cancelled(s, task_id) {
            return Ok(());
        }
        let batch: Vec<Row> = s.run(|c| {
            Box::pin(async move {
                sqlx::query_as(
                    "SELECT id, thumbnail_path, path FROM media WHERE laplacian_score IS NULL LIMIT ?",
                )
                .bind(BATCH)
                .fetch_all(c)
                .await
            })
        })?;
        if batch.is_empty() {
            break;
        }
        let scores = par_map(WORKERS, &batch, |(_, thumb, path)| {
            score_media(&thumb_dir, thumb.as_deref(), path)
        });
        processed += batch.len() as i64;
        let id = task_id.to_string();
        s.tx(move |c| {
            Box::pin(async move {
                for ((media_id, _, _), score) in batch.iter().zip(&scores) {
                    sqlx::query("UPDATE media SET laplacian_score = ? WHERE id = ?")
                        .bind(score)
                        .bind(media_id)
                        .execute(&mut *c)
                        .await?;
                }
                let remaining: i64 = sqlx::query_scalar(count).fetch_one(&mut *c).await?;
                tasks::set_counts(c, &id, processed + remaining, processed).await
            })
        })?;
    }
    let id = task_id.to_string();
    s.run(move |c| Box::pin(async move { tasks::finish(c, &id, status::COMPLETED).await }))?;
    Ok(())
}
