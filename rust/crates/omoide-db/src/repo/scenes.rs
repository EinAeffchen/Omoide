//! `scene` rows (video scene frames).

use sqlx::SqliteConnection;

#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct SceneRow {
    pub id: i64,
    pub media_id: i64,
    pub start_time: f64,
    pub end_time: f64,
    pub thumbnail_path: Option<String>,
}

/// `media.scenes` (the relationship has no `order_by`: SQLite returns them
/// by the `media_id` index, i.e. in id order).
pub async fn for_media(c: &mut SqliteConnection, media_id: i64) -> sqlx::Result<Vec<SceneRow>> {
    sqlx::query_as("SELECT id, media_id, start_time, end_time, thumbnail_path FROM scene WHERE media_id = ? ORDER BY id")
        .bind(media_id)
        .fetch_all(c)
        .await
}

/// Inserts a new scene (`session.add(Scene(...))` + flush) and returns its id.
pub async fn insert(
    c: &mut SqliteConnection,
    media_id: i64,
    start_time: f64,
    end_time: f64,
    thumbnail_path: Option<&str>,
) -> sqlx::Result<i64> {
    let id = sqlx::query(
        "INSERT INTO scene (media_id, start_time, end_time, thumbnail_path, description, embedding) \
         VALUES (?, ?, ?, ?, NULL, NULL)",
    )
    .bind(media_id)
    .bind(start_time)
    .bind(end_time)
    .bind(thumbnail_path)
    .execute(c)
    .await?
    .last_insert_rowid();
    Ok(id)
}
