//! Events and place names (`app/tasks/organize.py`): the rebuild's reads
//! and writes and the geocoding batches. Nothing here commits.

use sqlx::SqliteConnection;

/// `(media id, created_at, exif city, exif country)` of every present,
/// error-free media by `created_at, id` (the LEFT JOIN repeats a media
/// with several EXIF rows, as Python's does).
pub type EventRow = (i64, String, Option<String>, Option<String>);

pub async fn event_rows(c: &mut SqliteConnection) -> sqlx::Result<Vec<EventRow>> {
    sqlx::query_as(
        "SELECT media.id, media.created_at, exifdata.city, exifdata.country \
         FROM media LEFT OUTER JOIN exifdata ON exifdata.media_id = media.id \
         WHERE media.processing_error IS NULL AND media.missing_since IS NULL \
         ORDER BY media.created_at ASC, media.id ASC",
    )
    .fetch_all(c)
    .await
}

/// `(title, media ids)` of every renamed event with a title and media, by
/// id.
pub async fn renamed_events(c: &mut SqliteConnection) -> sqlx::Result<Vec<(String, Vec<i64>)>> {
    let events: Vec<(i64, Option<String>)> =
        sqlx::query_as("SELECT id, title FROM event WHERE title_is_custom IS 1 ORDER BY id")
            .fetch_all(&mut *c)
            .await?;
    let mut out = Vec::new();
    for (id, title) in events {
        let Some(title) = title.filter(|t| !t.is_empty()) else {
            continue;
        };
        let media: Vec<i64> =
            sqlx::query_scalar("SELECT media_id FROM eventmedialink WHERE event_id = ?")
                .bind(id)
                .fetch_all(&mut *c)
                .await?;
        if !media.is_empty() {
            out.push((title, media));
        }
    }
    Ok(out)
}

pub async fn delete_all(c: &mut SqliteConnection) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM eventmedialink")
        .execute(&mut *c)
        .await?;
    sqlx::query("DELETE FROM event").execute(c).await?;
    Ok(())
}

pub struct NewEvent {
    pub title: Option<String>,
    pub title_is_custom: bool,
    pub start_at: String,
    pub end_at: String,
    pub cover_media_id: i64,
    pub media: Vec<i64>,
}

/// Inserts the event (`media_count` = its media) and its links.
pub async fn insert_event(c: &mut SqliteConnection, e: &NewEvent) -> sqlx::Result<i64> {
    let id = sqlx::query(
        "INSERT INTO event (title, title_is_custom, start_at, end_at, media_count, cover_media_id) \
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(&e.title)
    .bind(e.title_is_custom)
    .bind(&e.start_at)
    .bind(&e.end_at)
    .bind(e.media.len() as i64)
    .bind(e.cover_media_id)
    .execute(&mut *c)
    .await?
    .last_insert_rowid();
    for media_id in &e.media {
        sqlx::query("INSERT INTO eventmedialink (event_id, media_id) VALUES (?, ?)")
            .bind(id)
            .bind(media_id)
            .execute(&mut *c)
            .await?;
    }
    Ok(id)
}

const PENDING_PLACES: &str =
    "exifdata.lat IS NOT NULL AND exifdata.lon IS NOT NULL AND exifdata.city IS NULL";

pub async fn count_pending_places(c: &mut SqliteConnection) -> sqlx::Result<i64> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT count(*) FROM exifdata WHERE {PENDING_PLACES}"
    )))
    .fetch_one(c)
    .await
}

/// `(exif id, lat, lon)` of up to `limit` rows without a city.
pub async fn pending_places(
    c: &mut SqliteConnection,
    limit: i64,
) -> sqlx::Result<Vec<(i64, f64, f64)>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT id, lat, lon FROM exifdata WHERE {PENDING_PLACES} LIMIT ?"
    )))
    .bind(limit)
    .fetch_all(c)
    .await
}

pub async fn set_place(
    c: &mut SqliteConnection,
    exif_id: i64,
    city: &str,
    country: &str,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE exifdata SET city = ?, country = ? WHERE id = ?")
        .bind(city)
        .bind(country)
        .bind(exif_id)
        .execute(c)
        .await?;
    Ok(())
}
