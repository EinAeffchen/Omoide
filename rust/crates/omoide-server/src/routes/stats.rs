//! `app/api/stats.py`: library statistics and the camera list. The SQL
//! follows SQLAlchemy's, so ties come back in the same order.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use serde::Serialize;
use sqlx::SqliteConnection;

use crate::error::ApiResult;
use crate::state::AppState;

#[derive(Debug, Serialize)]
pub struct StatsTotals {
    media: i64,
    images: i64,
    videos: i64,
    favorites: i64,
    size_bytes: i64,
    video_seconds: f64,
    with_gps: i64,
    persons: i64,
    faces: i64,
    tags: i64,
    albums: i64,
    events: i64,
    // F169: the counts above include every stored media; the galleries hide
    // unreadable (broken) files and keep missing ones.
    library_media: i64,
    library_images: i64,
    library_videos: i64,
    missing_media: i64,
    broken_media: i64,
}

#[derive(Debug, Serialize)]
pub struct YearCount {
    year: i64,
    images: i64,
    videos: i64,
}

#[derive(Debug, Serialize)]
pub struct MonthCount {
    month: String,
    count: i64,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct CameraCount {
    make: Option<String>,
    model: Option<String>,
    count: i64,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct TagCount {
    id: i64,
    name: String,
    count: i64,
}

#[derive(Debug, Serialize)]
pub struct PersonCount {
    id: i64,
    name: Option<String>,
    count: i64,
}

#[derive(Debug, Serialize)]
pub struct LibraryStats {
    totals: StatsTotals,
    per_year: Vec<YearCount>,
    per_month: Vec<MonthCount>,
    cameras: Vec<CameraCount>,
    top_tags: Vec<TagCount>,
    top_people: Vec<PersonCount>,
}

/// `_scalar`: the first value, `0` for none or NULL.
async fn scalar(c: &mut SqliteConnection, sql: &'static str) -> sqlx::Result<i64> {
    Ok(sqlx::query_scalar::<_, Option<i64>>(sql)
        .fetch_optional(c)
        .await?
        .flatten()
        .unwrap_or(0))
}

const CAMERAS: &str = "SELECT exifdata.make, exifdata.model, count(exifdata.id) AS count \
     FROM exifdata WHERE exifdata.model IS NOT NULL GROUP BY exifdata.make, exifdata.model \
     ORDER BY count(exifdata.id) DESC";

/// `GET /api/stats`.
pub async fn get_stats(State(state): State<Arc<AppState>>) -> ApiResult<Json<LibraryStats>> {
    let mut c = state.pool().acquire().await?;
    let c = &mut *c;
    let video_seconds: Option<f64> = sqlx::query_scalar(
        "SELECT sum(media.duration) FROM media WHERE media.duration IS NOT NULL",
    )
    .fetch_optional(&mut *c)
    .await?
    .flatten();
    let totals = StatsTotals {
        media: scalar(c, "SELECT count(media.id) FROM media").await?,
        images: scalar(
            c,
            "SELECT count(media.id) FROM media WHERE media.duration IS NULL",
        )
        .await?,
        videos: scalar(
            c,
            "SELECT count(media.id) FROM media WHERE media.duration IS NOT NULL",
        )
        .await?,
        favorites: scalar(
            c,
            "SELECT count(media.id) FROM media WHERE media.is_favorite IS 1",
        )
        .await?,
        size_bytes: scalar(c, "SELECT sum(media.size) FROM media").await?,
        video_seconds: video_seconds.unwrap_or(0.0),
        with_gps: scalar(
            c,
            "SELECT count(exifdata.id) FROM exifdata WHERE exifdata.lat IS NOT NULL",
        )
        .await?,
        persons: scalar(c, "SELECT count(person.id) FROM person").await?,
        faces: scalar(c, "SELECT count(face.id) FROM face").await?,
        tags: scalar(c, "SELECT count(tag.id) FROM tag").await?,
        albums: scalar(c, "SELECT count(album.id) FROM album").await?,
        events: scalar(c, "SELECT count(event.id) FROM event").await?,
        library_media: scalar(
            c,
            "SELECT count(media.id) FROM media WHERE media.processing_error IS NULL",
        )
        .await?,
        library_images: scalar(
            c,
            "SELECT count(media.id) FROM media \
             WHERE media.duration IS NULL AND media.processing_error IS NULL",
        )
        .await?,
        library_videos: scalar(
            c,
            "SELECT count(media.id) FROM media \
             WHERE media.duration IS NOT NULL AND media.processing_error IS NULL",
        )
        .await?,
        missing_media: scalar(
            c,
            "SELECT count(media.id) FROM media WHERE media.missing_since IS NOT NULL",
        )
        .await?,
        broken_media: scalar(
            c,
            "SELECT count(media.id) FROM media WHERE media.processing_error IS NOT NULL",
        )
        .await?,
    };

    let years: Vec<(Option<String>, Option<i64>, Option<i64>)> = sqlx::query_as(
        "SELECT strftime('%Y', media.created_at) AS year, \
         sum(iif(media.duration IS NULL, 1, 0)), sum(iif(media.duration IS NOT NULL, 1, 0)) \
         FROM media GROUP BY year ORDER BY strftime('%Y', media.created_at) ASC",
    )
    .fetch_all(&mut *c)
    .await?;
    let per_year = years
        .into_iter()
        .filter_map(|(year, images, videos)| {
            Some(YearCount {
                year: year?.parse().ok()?,
                images: images.unwrap_or(0),
                videos: videos.unwrap_or(0),
            })
        })
        .collect();

    // The last 24 months; a NULL month still takes one of the places.
    let months: Vec<(Option<String>, i64)> = sqlx::query_as(
        "SELECT strftime('%Y-%m', media.created_at) AS month, count(media.id) \
         FROM media GROUP BY month ORDER BY strftime('%Y-%m', media.created_at) DESC LIMIT 24",
    )
    .fetch_all(&mut *c)
    .await?;
    let mut per_month: Vec<MonthCount> = months
        .into_iter()
        .filter_map(|(month, count)| {
            Some(MonthCount {
                month: month?,
                count,
            })
        })
        .collect();
    per_month.reverse();

    let cameras = sqlx::query_as(sqlx::AssertSqlSafe(format!("{CAMERAS} LIMIT 15")))
        .fetch_all(&mut *c)
        .await?;
    let top_tags = sqlx::query_as(
        "SELECT tag.id, tag.name, count(mediataglink.media_id) AS count FROM tag \
         JOIN mediataglink ON mediataglink.tag_id = tag.id GROUP BY tag.id \
         ORDER BY count(mediataglink.media_id) DESC LIMIT 15",
    )
    .fetch_all(&mut *c)
    .await?;
    let people: Vec<(i64, Option<String>, Option<i64>)> = sqlx::query_as(
        "SELECT person.id, person.name, person.appearance_count FROM person \
         WHERE person.name IS NOT NULL ORDER BY person.appearance_count DESC LIMIT 15",
    )
    .fetch_all(&mut *c)
    .await?;
    let top_people = people
        .into_iter()
        .map(|(id, name, count)| PersonCount {
            id,
            name,
            count: count.unwrap_or(0),
        })
        .collect();

    Ok(Json(LibraryStats {
        totals,
        per_year,
        per_month,
        cameras,
        top_tags,
        top_people,
    }))
}

/// `GET /api/stats/cameras`: every camera, for the media grid's filter.
pub async fn list_cameras(State(state): State<Arc<AppState>>) -> ApiResult<Json<Vec<CameraCount>>> {
    let mut c = state.pool().acquire().await?;
    Ok(Json(sqlx::query_as(CAMERAS).fetch_all(&mut *c).await?))
}
