//! `app/api/events.py`: automatically clustered events, renaming them and
//! turning one into an album.

use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path as UrlPath, RawQuery, State};
use axum::http::HeaderMap;
use omoide_ml::tagging::py_strip;
use serde::Serialize;
use sqlx::SqliteConnection;

use crate::body::Body;
use crate::error::{ApiError, ApiResult};
use crate::models::{CursorPage, MediaPreview};
use crate::pagination::{KeyKind, Page, SortKey, paginate};
use crate::params::{Checks, QueryMap};
use crate::pyjson::py_dt;
use crate::routes::albums::{AlbumRead, insert_album, insert_links, read_album};
use crate::routes::media::listing::{NEWEST_FIRST, preview_page};
use crate::state::AppState;

/// `EventRead`.
#[derive(Debug, Clone, Serialize)]
pub struct EventRead {
    pub id: i64,
    pub title: Option<String>,
    pub start_at: String,
    pub end_at: String,
    pub media_count: i64,
    pub cover_thumbnail: Option<String>,
}

/// `EventPage`.
#[derive(Debug, Clone, Serialize)]
pub struct EventPage {
    pub items: Vec<EventRead>,
    pub next_cursor: Option<String>,
}

#[derive(sqlx::FromRow)]
struct EventRow {
    id: i64,
    title: Option<String>,
    start_at: String,
    end_at: String,
    media_count: i64,
    cover_media_id: Option<i64>,
}

const EVENT_COLUMNS: &str = "event.id, event.title, event.start_at, event.end_at, \
     event.media_count, event.cover_media_id";

fn event_not_found() -> ApiError {
    ApiError::not_found("Event not found")
}

async fn event_row(c: &mut SqliteConnection, event_id: i64) -> sqlx::Result<Option<EventRow>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {EVENT_COLUMNS} FROM event WHERE event.id = ?"
    )))
    .bind(event_id)
    .fetch_optional(c)
    .await
}

/// `_event_read`: the cover's thumbnail (even an empty one), else the
/// newest present media's.
async fn event_read(c: &mut SqliteConnection, event: EventRow) -> sqlx::Result<EventRead> {
    let mut cover_thumbnail = None;
    if let Some(cover) = event.cover_media_id.filter(|id| *id != 0) {
        let thumb: Option<Option<String>> =
            sqlx::query_scalar("SELECT media.thumbnail_path FROM media WHERE media.id = ?")
                .bind(cover)
                .fetch_optional(&mut *c)
                .await?;
        cover_thumbnail = thumb.flatten();
    }
    if cover_thumbnail.is_none() {
        cover_thumbnail = sqlx::query_scalar(
            "SELECT media.thumbnail_path FROM media JOIN eventmedialink ON \
             eventmedialink.media_id = media.id WHERE eventmedialink.event_id = ? AND \
             media.thumbnail_path IS NOT NULL AND media.missing_since IS NULL \
             ORDER BY media.created_at DESC LIMIT ? OFFSET ?",
        )
        .bind(event.id)
        .bind(1)
        .bind(0)
        .fetch_optional(&mut *c)
        .await?;
    }
    Ok(EventRead {
        id: event.id,
        title: event.title,
        start_at: py_dt(&event.start_at),
        end_at: py_dt(&event.end_at),
        media_count: event.media_count,
        cover_thumbnail,
    })
}

fn event_path_id(raw: &str) -> ApiResult<i64> {
    let mut checks = Checks::new();
    let id = checks.path_int("event_id", raw);
    checks.finish()?;
    Ok(id.unwrap_or_default())
}

/// `GET /api/events?cursor=&limit=30`: newest event first.
pub async fn list_events(
    State(state): State<Arc<AppState>>,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<EventPage>> {
    let q = QueryMap::parse(query.as_deref());
    let mut checks = Checks::new();
    let cursor = q.get("cursor").map(str::to_owned);
    let limit = checks.query_int_in(&q, "limit", 30, Some(1), Some(100));
    checks.finish()?;
    const KEYS: [SortKey; 2] = [
        SortKey::new("event.start_at", false, KeyKind::DateTime),
        SortKey::new("event.id", false, KeyKind::Int),
    ];
    let mut c = state.pool().acquire().await?;
    let (rows, next_cursor) = paginate::<EventRow>(
        &mut c,
        EVENT_COLUMNS,
        "FROM event WHERE 1",
        |_| {},
        Page {
            keys: &KEYS,
            cursor: cursor.as_deref(),
            limit: limit.unwrap_or(30),
            tag: "",
        },
    )
    .await?;
    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        items.push(event_read(&mut c, row).await?);
    }
    Ok(Json(EventPage { items, next_cursor }))
}

/// `GET /api/events/{event_id}`.
pub async fn get_event(
    State(state): State<Arc<AppState>>,
    UrlPath(event_id): UrlPath<String>,
) -> ApiResult<Json<EventRead>> {
    let event_id = event_path_id(&event_id)?;
    let mut c = state.pool().acquire().await?;
    let row = event_row(&mut c, event_id)
        .await?
        .ok_or_else(event_not_found)?;
    Ok(Json(event_read(&mut c, row).await?))
}

/// `PATCH /api/events/{event_id}` (`EventUpdate`): a custom title, kept by
/// later event rebuilds.
pub async fn update_event(
    State(state): State<Arc<AppState>>,
    UrlPath(event_id): UrlPath<String>,
    headers: HeaderMap,
    bytes: Bytes,
) -> ApiResult<Json<EventRead>> {
    let mut checks = Checks::new();
    let event_id = checks.path_int("event_id", &event_id);
    let body = Body::parse(&headers, &bytes, &mut checks)?;
    let title = body
        .str(&mut checks, "title")
        .and_then(|t| Body::check_len(&mut checks, "title", t, Some(1), Some(200)));
    checks.finish()?;
    let (event_id, title) = (event_id.unwrap_or_default(), title.unwrap_or_default());
    let mut tx = state.pool().begin().await?;
    if event_row(&mut tx, event_id).await?.is_none() {
        return Err(event_not_found());
    }
    sqlx::query("UPDATE event SET title=?, title_is_custom=? WHERE event.id = ?")
        .bind(py_strip(&title))
        .bind(true)
        .bind(event_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    let mut c = state.pool().acquire().await?;
    let row = event_row(&mut c, event_id)
        .await?
        .ok_or_else(event_not_found)?;
    Ok(Json(event_read(&mut c, row).await?))
}

/// `POST /api/events/{event_id}/convert-to-album` (`EventToAlbumRequest`):
/// the event's media move into a new album and the event is removed.
pub async fn convert_event_to_album(
    State(state): State<Arc<AppState>>,
    UrlPath(event_id): UrlPath<String>,
    headers: HeaderMap,
    bytes: Bytes,
) -> ApiResult<Json<AlbumRead>> {
    let mut checks = Checks::new();
    let event_id = checks.path_int("event_id", &event_id);
    let body = Body::parse(&headers, &bytes, &mut checks)?;
    let name = body.opt_str(&mut checks, "name").and_then(|n| match n {
        Some(n) => Body::check_len(&mut checks, "name", n, None, Some(200)).map(Some),
        None => Some(None),
    });
    checks.finish()?;
    let (event_id, name) = (event_id.unwrap_or_default(), name.flatten());
    let mut tx = state.pool().begin().await?;
    let event = event_row(&mut tx, event_id)
        .await?
        .ok_or_else(event_not_found)?;
    // `(body.name or event.title or "").strip()`, else the date range
    let chosen = name
        .filter(|n| !n.is_empty())
        .or(event.title.clone().filter(|t| !t.is_empty()))
        .unwrap_or_default();
    let mut album_name = py_strip(&chosen).to_string();
    if album_name.is_empty() {
        album_name = format!(
            "{} – {}",
            &event.start_at[..10.min(event.start_at.len())],
            &event.end_at[..10.min(event.end_at.len())]
        );
    }
    let album_id = insert_album(&mut tx, &album_name, None, event.cover_media_id).await?;
    let media_ids: Vec<i64> = sqlx::query_scalar(
        "SELECT eventmedialink.media_id FROM eventmedialink WHERE eventmedialink.event_id = ?",
    )
    .bind(event_id)
    .fetch_all(&mut *tx)
    .await?;
    insert_links(&mut tx, album_id, &media_ids).await?;
    sqlx::query("DELETE FROM eventmedialink WHERE eventmedialink.event_id = ?")
        .bind(event_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM event WHERE event.id = ?")
        .bind(event_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    let mut c = state.pool().acquire().await?;
    let album = read_album(&mut c, album_id).await?;
    tracing::info!(
        "Converted event {event_id} to album {} ({})",
        album.id,
        album.name
    );
    Ok(Json(album))
}

/// `GET /api/events/{event_id}/media?cursor=&limit=50`.
pub async fn list_event_media(
    State(state): State<Arc<AppState>>,
    UrlPath(event_id): UrlPath<String>,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<CursorPage<MediaPreview>>> {
    let q = QueryMap::parse(query.as_deref());
    let mut checks = Checks::new();
    let event_id = checks.path_int("event_id", &event_id);
    let cursor = q.get("cursor").map(str::to_owned);
    let limit = checks.query_int_in(&q, "limit", 50, Some(1), Some(200));
    checks.finish()?;
    let (event_id, limit) = (event_id.unwrap_or_default(), limit.unwrap_or(50));
    {
        let mut c = state.pool().acquire().await?;
        if event_row(&mut c, event_id).await?.is_none() {
            return Err(event_not_found());
        }
    }
    preview_page(
        &state,
        "FROM media JOIN eventmedialink ON eventmedialink.media_id = media.id WHERE ",
        |q| {
            q.push("eventmedialink.event_id = ")
                .push_bind(event_id)
                .push(" AND media.processing_error IS NULL AND media.missing_since IS NULL");
        },
        &NEWEST_FIRST,
        cursor.as_deref(),
        limit,
        "",
    )
    .await
}
