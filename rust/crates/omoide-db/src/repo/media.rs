//! `media` rows as the processing pipeline sees them, and
//! `app/records.py::delete_record`.

use super::{persons, placeholders};
use sqlx::{QueryBuilder, Sqlite, SqliteConnection};
use std::path::{Path, PathBuf};

/// The `media` columns processing reads and writes.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct MediaRow {
    pub id: i64,
    pub path: String,
    pub filename: String,
    pub duration: Option<f64>,
    pub inserted_at: String,
    pub extracted_scenes: bool,
    pub faces_extracted: bool,
    pub embeddings_created: bool,
    pub ran_auto_tagging: bool,
    pub laplacian_score: Option<f64>,
    pub missing_since: Option<String>,
    pub missing_confirmed: bool,
    pub processing_error: Option<String>,
}

pub(crate) const COLUMNS: &str = "media.id, media.path, media.filename, media.duration, media.inserted_at, \
     media.extracted_scenes, media.faces_extracted, media.embeddings_created, \
     media.ran_auto_tagging, media.laplacian_score, media.missing_since, \
     media.missing_confirmed, media.processing_error";

/// Media processing considers: not missing, no processing error.
const PROCESSABLE: &str = "media.missing_since IS NULL AND media.processing_error IS NULL";

pub async fn get(c: &mut SqliteConnection, id: i64) -> sqlx::Result<Option<MediaRow>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM media WHERE media.id = ?"
    )))
    .bind(id)
    .fetch_optional(c)
    .await
}

/// Writes back the processing columns of `media` (everything processing
/// changes; other columns, e.g. a rating set meanwhile, are left alone).
pub async fn save_processing_state(c: &mut SqliteConnection, m: &MediaRow) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE media SET extracted_scenes = ?, faces_extracted = ?, embeddings_created = ?, \
         ran_auto_tagging = ?, laplacian_score = ?, missing_since = ?, missing_confirmed = ?, \
         processing_error = ? WHERE id = ?",
    )
    .bind(m.extracted_scenes)
    .bind(m.faces_extracted)
    .bind(m.embeddings_created)
    .bind(m.ran_auto_tagging)
    .bind(m.laplacian_score)
    .bind(&m.missing_since)
    .bind(m.missing_confirmed)
    .bind(&m.processing_error)
    .bind(m.id)
    .execute(c)
    .await?;
    Ok(())
}

/// `_count_media_to_process`: processable media matching any of
/// `conditions` (SQL over `media`); 0 without conditions.
pub async fn count_pending(c: &mut SqliteConnection, conditions: &[&str]) -> sqlx::Result<i64> {
    if conditions.is_empty() {
        return Ok(0);
    }
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT count(media.id) FROM media WHERE ({}) AND {PROCESSABLE}",
        conditions.join(" OR ")
    )))
    .fetch_one(c)
    .await
}

/// `_fetch_media_batch_to_process`: up to `limit` such media, shortest
/// first (photos, `duration` NULL, sort first).
pub async fn fetch_pending(
    c: &mut SqliteConnection,
    conditions: &[&str],
    limit: i64,
) -> sqlx::Result<Vec<MediaRow>> {
    if conditions.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM media WHERE ({}) AND {PROCESSABLE} \
         ORDER BY media.duration ASC LIMIT ?",
        conditions.join(" OR ")
    )))
    .bind(limit)
    .fetch_all(c)
    .await
}

/// `run_single_processor`'s count: processable media, optionally filtered
/// by the processor's pending condition.
pub async fn count_processable(
    c: &mut SqliteConnection,
    pending: Option<&str>,
) -> sqlx::Result<i64> {
    let filter = pending.map(|p| format!(" AND ({p})")).unwrap_or_default();
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT count(media.id) FROM media WHERE {PROCESSABLE}{filter}"
    )))
    .fetch_one(c)
    .await
}

/// `run_single_processor`'s batch: by id with an offset when paging,
/// otherwise shortest first.
pub async fn fetch_processable(
    c: &mut SqliteConnection,
    pending: Option<&str>,
    offset_paging: bool,
    offset: i64,
    limit: i64,
) -> sqlx::Result<Vec<MediaRow>> {
    let filter = pending.map(|p| format!(" AND ({p})")).unwrap_or_default();
    let order = if offset_paging {
        "ORDER BY media.id ASC LIMIT ? OFFSET ?"
    } else {
        "ORDER BY media.duration ASC LIMIT ?"
    };
    let sql = format!("SELECT {COLUMNS} FROM media WHERE {PROCESSABLE}{filter} {order}");
    let mut q = sqlx::query_as(sqlx::AssertSqlSafe(sql)).bind(limit);
    if offset_paging {
        q = q.bind(offset);
    }
    q.fetch_all(c).await
}

/// `run_processors_for_media`'s batch: the given ids that are not missing
/// (in table order, as SQLite returns an `IN` lookup by primary key).
pub async fn fetch_present_by_ids(
    c: &mut SqliteConnection,
    ids: &[i64],
) -> sqlx::Result<Vec<MediaRow>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let sql = format!(
        "SELECT {COLUMNS} FROM media WHERE media.id IN ({}) AND media.missing_since IS NULL",
        placeholders(ids.len())
    );
    let mut q = sqlx::query_as(sqlx::AssertSqlSafe(sql));
    for id in ids {
        q = q.bind(id);
    }
    q.fetch_all(c).await
}

/// The next `limit` present media with embeddings after `after_id`, by id
/// (`app/tasks/auto_tagging.py`'s batches).
pub async fn fetch_embedded_after(
    c: &mut SqliteConnection,
    after_id: i64,
    limit: i64,
) -> sqlx::Result<Vec<MediaRow>> {
    let condition = crate::clip_index::tagging_condition(c).await?;
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM media WHERE media.id > ? AND media.missing_since IS NULL
         AND {condition} ORDER BY media.id LIMIT ?"
    )))
    .bind(after_id)
    .bind(limit)
    .fetch_all(c)
    .await
}

/// Paths the caller deletes after [`delete_record`] committed.
#[derive(Debug, Default)]
pub struct DeletedFiles {
    pub paths: Vec<PathBuf>,
}

/// `delete_record(media_id)`: the media row and everything referencing it;
/// returns the media/face thumbnails and the converted copy to unlink once
/// the transaction is committed (`None` when the media doesn't exist).
pub async fn delete_record(
    c: &mut SqliteConnection,
    media_id: i64,
    thumb_dir: &Path,
    converted_copy: &Path,
) -> sqlx::Result<Option<DeletedFiles>> {
    let Some(thumbnail): Option<Option<String>> =
        sqlx::query_scalar("SELECT thumbnail_path FROM media WHERE id = ?")
            .bind(media_id)
            .fetch_optional(&mut *c)
            .await?
    else {
        return Ok(None);
    };
    let mut files = DeletedFiles::default();
    sqlx::query("UPDATE media SET derived_from_id = NULL WHERE derived_from_id = ?")
        .bind(media_id)
        .execute(&mut *c)
        .await?;
    let thumbnail = thumbnail
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| media_id.to_string());
    let thumb = thumb_dir.join(thumbnail);
    if thumb.is_file() {
        files.paths.push(thumb);
    }
    if converted_copy.is_file() {
        files.paths.push(converted_copy.to_path_buf());
    }
    let faces: Vec<(i64, Option<i64>, Option<String>)> =
        sqlx::query_as("SELECT id, person_id, thumbnail_path FROM face WHERE media_id = ?")
            .bind(media_id)
            .fetch_all(&mut *c)
            .await?;
    // Python collects into a set; the iteration order of small int sets is
    // ascending, which only matters for the order of profile updates.
    let mut affected: std::collections::BTreeSet<i64> = sqlx::query_scalar::<_, Option<i64>>(
        "SELECT person_id FROM personmedialink WHERE media_id = ?",
    )
    .bind(media_id)
    .fetch_all(&mut *c)
    .await?
    .into_iter()
    .flatten()
    .collect();
    for (face_id, person_id, face_thumb) in &faces {
        if let Some(pid) = person_id {
            affected.insert(*pid);
        }
        if let Some(t) = face_thumb.as_deref().filter(|t| !t.is_empty()) {
            let path = thumb_dir.join(t);
            if path.is_file() {
                files.paths.push(path);
            }
        }
        sqlx::query("DELETE FROM face_embeddings WHERE face_id = ?")
            .bind(face_id)
            .execute(&mut *c)
            .await?;
    }
    crate::clip_index::invalidate(&mut *c, media_id, None).await?;
    for sql in [
        "UPDATE person SET profile_face_id = NULL WHERE profile_face_id IN \
         (SELECT id FROM face WHERE media_id = ?)",
        "DELETE FROM face WHERE media_id = ?",
        "DELETE FROM personmedialink WHERE media_id = ?",
        "DELETE FROM mediataglink WHERE media_id = ?",
        "DELETE FROM mediatagfeedback WHERE media_id = ?",
        "DELETE FROM taggingfeature WHERE media_id = ?",
        "DELETE FROM exifdata WHERE media_id = ?",
        "DELETE FROM scene WHERE media_id = ?",
        "DELETE FROM person_relationship WHERE last_media_id = ?",
        "DELETE FROM duplicatemedia WHERE media_id = ?",
    ] {
        sqlx::query(sql).bind(media_id).execute(&mut *c).await?;
    }
    sqlx::query("DELETE FROM duplicateignore WHERE media_id_a = ? OR media_id_b = ?")
        .bind(media_id)
        .bind(media_id)
        .execute(&mut *c)
        .await?;
    sqlx::query("DELETE FROM albummedialink WHERE media_id = ?")
        .bind(media_id)
        .execute(&mut *c)
        .await?;
    let events: Vec<i64> =
        sqlx::query_scalar("SELECT event_id FROM eventmedialink WHERE media_id = ?")
            .bind(media_id)
            .fetch_all(&mut *c)
            .await?;
    sqlx::query("DELETE FROM eventmedialink WHERE media_id = ?")
        .bind(media_id)
        .execute(&mut *c)
        .await?;
    if !events.is_empty() {
        let mut q: QueryBuilder<Sqlite> = QueryBuilder::new(
            "UPDATE event SET media_count = media_count - 1 WHERE media_count > 0 AND id IN (",
        );
        let mut sep = q.separated(", ");
        for id in &events {
            sep.push_bind(id);
        }
        q.push(")");
        q.build().execute(&mut *c).await?;
    }
    for sql in [
        "UPDATE album SET cover_media_id = NULL WHERE cover_media_id = ?",
        "UPDATE event SET cover_media_id = NULL WHERE cover_media_id = ?",
    ] {
        sqlx::query(sql).bind(media_id).execute(&mut *c).await?;
    }
    for pid in affected {
        persons::auto_select_profile_face(&mut *c, pid).await?;
    }
    sqlx::query("DELETE FROM media WHERE id = ?")
        .bind(media_id)
        .execute(&mut *c)
        .await?;
    Ok(Some(files))
}
