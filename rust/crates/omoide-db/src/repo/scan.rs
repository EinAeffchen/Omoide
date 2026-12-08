//! What the scan, the missing-files cleanup and `link_derivatives` read and
//! write in `media` (`app/tasks/scan.py`, `app/tasks/maintenance.py`,
//! `app/xmp.py::link_derivatives`).

use super::{placeholders, sa_datetime, utc_now};
use chrono::NaiveDateTime;
use sqlx::{Row, SqliteConnection};

/// A media row `process_file` prepared (`Media(...)` before the insert).
#[derive(Debug, Clone, PartialEq)]
pub struct NewMedia {
    pub path: String,
    pub filename: String,
    pub size: i64,
    pub duration: Option<f64>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    /// Naive local time (`created_at`).
    pub created_at: NaiveDateTime,
    pub phash: Option<String>,
}

/// Inserts `m` with the model defaults (`views` 0, flags false,
/// `inserted_at` = now in UTC (Python: local, F136), `xmp_state` the JSON `null` SQLAlchemy's
/// JSON type writes for `None`); `None` when the path already exists
/// (Python's `IntegrityError`).
pub async fn insert_media(c: &mut SqliteConnection, m: &NewMedia) -> sqlx::Result<Option<i64>> {
    let done = sqlx::query(
        "INSERT INTO media (path, filename, thumbnail_path, size, duration, width, height, views, \
         inserted_at, created_at, faces_extracted, embeddings_created, ran_auto_tagging, \
         extracted_scenes, is_favorite, phash, missing_since, missing_confirmed, laplacian_score, \
         processing_error, rating, label, title, description, xmp_state, derived_from_id) \
         VALUES (?, ?, NULL, ?, ?, ?, ?, 0, ?, ?, 0, 0, 0, 0, 0, ?, NULL, 0, NULL, NULL, NULL, \
         NULL, NULL, NULL, 'null', NULL)",
    )
    .bind(&m.path)
    .bind(&m.filename)
    .bind(m.size)
    .bind(m.duration)
    .bind(m.width)
    .bind(m.height)
    .bind(utc_now())
    .bind(sa_datetime(m.created_at))
    .bind(&m.phash)
    .execute(c)
    .await;
    match done {
        Ok(done) => Ok(Some(done.last_insert_rowid())),
        Err(sqlx::Error::Database(e)) if e.is_unique_violation() => Ok(None),
        Err(e) => Err(e),
    }
}

pub async fn set_thumbnail(c: &mut SqliteConnection, id: i64, path: &str) -> sqlx::Result<()> {
    sqlx::query("UPDATE media SET thumbnail_path = ? WHERE id = ?")
        .bind(path)
        .bind(id)
        .execute(c)
        .await?;
    Ok(())
}

pub async fn set_processing_error(
    c: &mut SqliteConnection,
    id: i64,
    error: &str,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE media SET processing_error = ? WHERE id = ?")
        .bind(error)
        .bind(id)
        .execute(c)
        .await?;
    Ok(())
}

/// A known media under a scanned directory.
#[derive(Debug, Clone, PartialEq)]
pub struct KnownMedia {
    pub id: i64,
    pub path: String,
    pub missing: bool,
    /// Stored JSON text.
    pub xmp_state: Option<String>,
}

/// Media whose path sorts in `[lo, hi)` (the scan's prefix range).
pub async fn known_in_range(
    c: &mut SqliteConnection,
    lo: &str,
    hi: &str,
) -> sqlx::Result<Vec<KnownMedia>> {
    let rows = sqlx::query(
        "SELECT id, path, missing_since IS NOT NULL OR missing_confirmed, xmp_state FROM media \
         WHERE path >= ? AND path < ?",
    )
    .bind(lo)
    .bind(hi)
    .fetch_all(c)
    .await?;
    Ok(rows
        .iter()
        .map(|r| KnownMedia {
            id: r.get(0),
            path: r.get(1),
            missing: r.get(2),
            xmp_state: r.get(3),
        })
        .collect())
}

/// Clears the missing flags of media found again.
pub async fn clear_missing(c: &mut SqliteConnection, ids: &[i64]) -> sqlx::Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    let sql = format!(
        "UPDATE media SET missing_since = NULL, missing_confirmed = 0 WHERE id IN ({})",
        placeholders(ids.len())
    );
    let mut q = sqlx::query(sqlx::AssertSqlSafe(sql));
    for id in ids {
        q = q.bind(id);
    }
    q.execute(c).await?;
    Ok(())
}

pub async fn count_media(c: &mut SqliteConnection) -> sqlx::Result<i64> {
    sqlx::query_scalar("SELECT count(media.id) FROM media")
        .fetch_one(c)
        .await
}

/// A media as the missing-files cleanup sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct PresenceRow {
    pub id: i64,
    pub path: String,
    /// Stored text.
    pub missing_since: Option<String>,
    pub missing_confirmed: bool,
}

/// The next `limit` media after `last_id`, by id.
pub async fn presence_batch(
    c: &mut SqliteConnection,
    last_id: i64,
    limit: i64,
) -> sqlx::Result<Vec<PresenceRow>> {
    let rows = sqlx::query(
        "SELECT id, path, missing_since, missing_confirmed FROM media WHERE id > ? \
         ORDER BY id LIMIT ?",
    )
    .bind(last_id)
    .bind(limit)
    .fetch_all(c)
    .await?;
    Ok(rows
        .iter()
        .map(|r| PresenceRow {
            id: r.get(0),
            path: r.get(1),
            missing_since: r.get(2),
            missing_confirmed: r.get(3),
        })
        .collect())
}

pub async fn set_missing(
    c: &mut SqliteConnection,
    id: i64,
    missing_since: Option<&str>,
    missing_confirmed: bool,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE media SET missing_since = ?, missing_confirmed = ? WHERE id = ?")
        .bind(missing_since)
        .bind(missing_confirmed)
        .bind(id)
        .execute(c)
        .await?;
    Ok(())
}

/// A media as `link_derivatives` sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct DerivativeRow {
    pub id: i64,
    pub path: String,
    pub is_video: bool,
    /// Stored JSON text.
    pub xmp_state: Option<String>,
    pub derived_from_id: Option<i64>,
}

/// Every media (`select(Media)`, table order).
pub async fn derivative_rows(c: &mut SqliteConnection) -> sqlx::Result<Vec<DerivativeRow>> {
    let rows =
        sqlx::query("SELECT id, path, duration IS NOT NULL, xmp_state, derived_from_id FROM media")
            .fetch_all(c)
            .await?;
    Ok(rows
        .iter()
        .map(|r| DerivativeRow {
            id: r.get(0),
            path: r.get(1),
            is_video: r.get(2),
            xmp_state: r.get(3),
            derived_from_id: r.get(4),
        })
        .collect())
}

pub async fn set_derived_from(
    c: &mut SqliteConnection,
    id: i64,
    source: Option<i64>,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE media SET derived_from_id = ? WHERE id = ?")
        .bind(source)
        .bind(id)
        .execute(c)
        .await?;
    Ok(())
}

/// A photo linked to its RAW original leaves the duplicate groups.
pub async fn delete_duplicate_entries(c: &mut SqliteConnection, id: i64) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM duplicatemedia WHERE media_id = ?")
        .bind(id)
        .execute(c)
        .await?;
    Ok(())
}
