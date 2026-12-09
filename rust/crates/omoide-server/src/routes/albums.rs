//! `app/api/albums.py`: albums, their media and covers.

use std::collections::HashSet;
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path as UrlPath, RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use omoide_db::repo::utc_now;
use omoide_ml::tagging::py_strip;
use omoide_tasks::person_clustering::py_int_set_order;
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::SqliteConnection;

use crate::body::Body;
use crate::error::{ApiError, ApiResult};
use crate::models::{CursorPage, MediaPreview};
use crate::params::{Checks, QueryMap};
use crate::pyjson::utc_dt;
use crate::routes::media::listing::{NEWEST_FIRST, preview_page};
use crate::state::AppState;

/// `AlbumRead`.
#[derive(Debug, Clone, Serialize)]
pub struct AlbumRead {
    pub id: i64,
    pub name: String,
    pub description: Option<String>,
    pub created_at: String,
    pub media_count: i64,
    pub cover_thumbnail: Option<String>,
}

#[derive(sqlx::FromRow)]
struct AlbumRow {
    id: i64,
    name: String,
    description: Option<String>,
    created_at: String,
    cover_media_id: Option<i64>,
}

const ALBUM_COLUMNS: &str =
    "album.id, album.name, album.description, album.created_at, album.cover_media_id";

fn album_not_found() -> ApiError {
    ApiError::not_found("Album not found")
}

fn album_path_id(raw: &str) -> ApiResult<i64> {
    let mut checks = Checks::new();
    let id = checks.path_int("album_id", raw);
    checks.finish()?;
    Ok(id.unwrap_or_default())
}

async fn album_row(c: &mut SqliteConnection, album_id: i64) -> sqlx::Result<Option<AlbumRow>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {ALBUM_COLUMNS} FROM album WHERE album.id = ?"
    )))
    .bind(album_id)
    .fetch_optional(c)
    .await
}

/// `_cover_thumbnail`: the chosen cover's thumbnail, else the newest
/// added present media's.
async fn cover_thumbnail(
    c: &mut SqliteConnection,
    album: &AlbumRow,
) -> sqlx::Result<Option<String>> {
    if let Some(cover) = album.cover_media_id.filter(|id| *id != 0) {
        let thumb: Option<Option<String>> =
            sqlx::query_scalar("SELECT media.thumbnail_path FROM media WHERE media.id = ?")
                .bind(cover)
                .fetch_optional(&mut *c)
                .await?;
        if let Some(Some(t)) = thumb.filter(|t| t.as_deref().is_some_and(|t| !t.is_empty())) {
            return Ok(Some(t));
        }
    }
    sqlx::query_scalar(
        "SELECT media.thumbnail_path FROM media JOIN albummedialink ON \
         albummedialink.media_id = media.id WHERE albummedialink.album_id = ? AND \
         media.thumbnail_path IS NOT NULL AND media.missing_since IS NULL \
         ORDER BY albummedialink.created_at DESC LIMIT ? OFFSET ?",
    )
    .bind(album.id)
    .bind(1)
    .bind(0)
    .fetch_optional(c)
    .await
}

/// `_album_read`.
async fn album_read(c: &mut SqliteConnection, album: AlbumRow) -> sqlx::Result<AlbumRead> {
    let media_count: i64 = sqlx::query_scalar(
        "SELECT count(albummedialink.media_id) AS count_1 FROM albummedialink \
         WHERE albummedialink.album_id = ?",
    )
    .bind(album.id)
    .fetch_one(&mut *c)
    .await?;
    let cover_thumbnail = cover_thumbnail(c, &album).await?;
    Ok(AlbumRead {
        id: album.id,
        name: album.name,
        description: album.description,
        created_at: utc_dt(&album.created_at),
        media_count,
        cover_thumbnail,
    })
}

/// The album's read model after a change (`None` when it is gone).
pub(crate) async fn read_album(c: &mut SqliteConnection, album_id: i64) -> ApiResult<AlbumRead> {
    let row = album_row(c, album_id).await?.ok_or_else(album_not_found)?;
    Ok(album_read(c, row).await?)
}

/// Inserts an album (`created_at` now, UTC) and returns its id.
pub(crate) async fn insert_album(
    c: &mut SqliteConnection,
    name: &str,
    description: Option<&str>,
    cover_media_id: Option<i64>,
) -> sqlx::Result<i64> {
    Ok(sqlx::query(
        "INSERT INTO album (name, description, created_at, cover_media_id) VALUES (?, ?, ?, ?)",
    )
    .bind(name)
    .bind(description)
    .bind(utc_now())
    .bind(cover_media_id)
    .execute(c)
    .await?
    .last_insert_rowid())
}

/// Links media to an album, one `created_at` per link like Python's
/// default factory.
pub(crate) async fn insert_links(
    c: &mut SqliteConnection,
    album_id: i64,
    media_ids: &[i64],
) -> sqlx::Result<()> {
    for media_id in media_ids {
        sqlx::query("INSERT INTO albummedialink (album_id, media_id, created_at) VALUES (?, ?, ?)")
            .bind(album_id)
            .bind(media_id)
            .bind(utc_now())
            .execute(&mut *c)
            .await?;
    }
    Ok(())
}

/// `GET /api/albums`: newest album first.
pub async fn list_albums(State(state): State<Arc<AppState>>) -> ApiResult<Json<Vec<AlbumRead>>> {
    let mut c = state.pool().acquire().await?;
    let rows: Vec<AlbumRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {ALBUM_COLUMNS} FROM album ORDER BY album.created_at DESC"
    )))
    .fetch_all(&mut *c)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push(album_read(&mut c, row).await?);
    }
    Ok(Json(out))
}

/// `name` with `min_length=1, max_length=200`.
fn album_name(body: &Body, checks: &mut Checks, required: bool) -> Option<Option<String>> {
    let name = if required {
        body.str(checks, "name").map(Some)
    } else {
        body.opt_str(checks, "name")
    }?;
    match name {
        Some(n) => Body::check_len(checks, "name", n, Some(1), Some(200)).map(Some),
        None => Some(None),
    }
}

/// `POST /api/albums` (`AlbumCreate`).
pub async fn create_album(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    bytes: Bytes,
) -> ApiResult<Json<AlbumRead>> {
    let mut checks = Checks::new();
    let body = Body::parse(&headers, &bytes, &mut checks)?;
    let name = album_name(&body, &mut checks, true);
    let description = body.opt_str(&mut checks, "description");
    checks.finish()?;
    let name = name.flatten().unwrap_or_default();
    let description = description.flatten();
    let mut tx = state.pool().begin().await?;
    let id = insert_album(&mut tx, py_strip(&name), description.as_deref(), None).await?;
    tx.commit().await?;
    let mut c = state.pool().acquire().await?;
    let album = read_album(&mut c, id).await?;
    tracing::info!("Created album {} ({})", album.id, album.name);
    Ok(Json(album))
}

/// `GET /api/albums/{album_id}`.
pub async fn get_album(
    State(state): State<Arc<AppState>>,
    UrlPath(album_id): UrlPath<String>,
) -> ApiResult<Json<AlbumRead>> {
    let album_id = album_path_id(&album_id)?;
    let mut c = state.pool().acquire().await?;
    Ok(Json(read_album(&mut c, album_id).await?))
}

/// `PATCH /api/albums/{album_id}` (`AlbumUpdate`): a new name, description
/// or cover (which must be in the album).
pub async fn update_album(
    State(state): State<Arc<AppState>>,
    UrlPath(album_id): UrlPath<String>,
    headers: HeaderMap,
    bytes: Bytes,
) -> ApiResult<Json<AlbumRead>> {
    let mut checks = Checks::new();
    let album_id = checks.path_int("album_id", &album_id);
    let body = Body::parse(&headers, &bytes, &mut checks)?;
    let name = album_name(&body, &mut checks, false);
    let description = body.opt_str(&mut checks, "description");
    let cover = body.opt_int(&mut checks, "cover_media_id");
    checks.finish()?;
    let album_id = album_id.unwrap_or_default();
    let (name, description, cover) = (name.flatten(), description.flatten(), cover.flatten());
    let mut tx = state.pool().begin().await?;
    if album_row(&mut tx, album_id).await?.is_none() {
        return Err(album_not_found());
    }
    if let Some(cover) = cover {
        let linked: Option<i64> = sqlx::query_scalar(
            "SELECT albummedialink.album_id FROM albummedialink \
             WHERE albummedialink.album_id = ? AND albummedialink.media_id = ?",
        )
        .bind(album_id)
        .bind(cover)
        .fetch_optional(&mut *tx)
        .await?;
        if linked.is_none() {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "Cover media is not part of this album",
            ));
        }
        sqlx::query("UPDATE album SET cover_media_id=? WHERE album.id = ?")
            .bind(cover)
            .bind(album_id)
            .execute(&mut *tx)
            .await?;
    }
    if let Some(name) = name {
        sqlx::query("UPDATE album SET name=? WHERE album.id = ?")
            .bind(py_strip(&name))
            .bind(album_id)
            .execute(&mut *tx)
            .await?;
    }
    if let Some(description) = description {
        sqlx::query("UPDATE album SET description=? WHERE album.id = ?")
            .bind(description)
            .bind(album_id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    let mut c = state.pool().acquire().await?;
    Ok(Json(read_album(&mut c, album_id).await?))
}

/// `DELETE /api/albums/{album_id}`: the album and its links (not the media).
pub async fn delete_album(
    State(state): State<Arc<AppState>>,
    UrlPath(album_id): UrlPath<String>,
) -> ApiResult<Json<Value>> {
    let album_id = album_path_id(&album_id)?;
    let mut tx = state.pool().begin().await?;
    if album_row(&mut tx, album_id).await?.is_none() {
        return Err(album_not_found());
    }
    sqlx::query("DELETE FROM albummedialink WHERE albummedialink.album_id = ?")
        .bind(album_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM album WHERE album.id = ?")
        .bind(album_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Json(json!({"status": "deleted"})))
}

/// The `AlbumMediaRequest` body and the album id.
fn media_request(raw_id: &str, headers: &HeaderMap, bytes: &[u8]) -> ApiResult<(i64, Vec<i64>)> {
    let mut checks = Checks::new();
    let album_id = checks.path_int("album_id", raw_id);
    let body = Body::parse(headers, bytes, &mut checks)?;
    let media_ids = body.int_list(&mut checks, "media_ids");
    checks.finish()?;
    Ok((album_id.unwrap_or_default(), media_ids.unwrap_or_default()))
}

fn push_id_list(q: &mut sqlx::QueryBuilder<sqlx::Sqlite>, ids: &[i64]) {
    q.push("(");
    let mut list = q.separated(", ");
    for id in ids {
        list.push_bind(*id);
    }
    q.push(")");
}

/// `POST /api/albums/{album_id}/media`: adds the existing media not yet
/// in the album (in Python's set order, which decides the newest link).
pub async fn add_media_to_album(
    State(state): State<Arc<AppState>>,
    UrlPath(album_id): UrlPath<String>,
    headers: HeaderMap,
    bytes: Bytes,
) -> ApiResult<Json<AlbumRead>> {
    let (album_id, media_ids) = media_request(&album_id, &headers, &bytes)?;
    let mut tx = state.pool().begin().await?;
    if album_row(&mut tx, album_id).await?.is_none() {
        return Err(album_not_found());
    }
    let mut existing: Vec<i64> = Vec::new();
    let mut valid: Vec<i64> = Vec::new();
    if !media_ids.is_empty() {
        let mut q = sqlx::QueryBuilder::new(
            "SELECT albummedialink.media_id FROM albummedialink WHERE albummedialink.album_id = ",
        );
        q.push_bind(album_id)
            .push(" AND albummedialink.media_id IN ");
        push_id_list(&mut q, &media_ids);
        existing = q.build_query_scalar().fetch_all(&mut *tx).await?;
        let mut q = sqlx::QueryBuilder::new("SELECT media.id FROM media WHERE media.id IN ");
        push_id_list(&mut q, &media_ids);
        valid = q.build_query_scalar().fetch_all(&mut *tx).await?;
    }
    let existing: HashSet<i64> = existing.into_iter().collect();
    let new: Vec<i64> = py_int_set_order(valid)
        .into_iter()
        .filter(|id| !existing.contains(id))
        .collect();
    insert_links(&mut tx, album_id, &py_int_set_order(new)).await?;
    tx.commit().await?;
    let mut c = state.pool().acquire().await?;
    Ok(Json(read_album(&mut c, album_id).await?))
}

/// `DELETE /api/albums/{album_id}/media`: removes the media (and the cover
/// when it is one of them).
pub async fn remove_media_from_album(
    State(state): State<Arc<AppState>>,
    UrlPath(album_id): UrlPath<String>,
    headers: HeaderMap,
    bytes: Bytes,
) -> ApiResult<Json<AlbumRead>> {
    let (album_id, media_ids) = media_request(&album_id, &headers, &bytes)?;
    let mut tx = state.pool().begin().await?;
    let Some(album) = album_row(&mut tx, album_id).await? else {
        return Err(album_not_found());
    };
    if !media_ids.is_empty() {
        let mut q =
            sqlx::QueryBuilder::new("DELETE FROM albummedialink WHERE albummedialink.album_id = ");
        q.push_bind(album_id)
            .push(" AND albummedialink.media_id IN ");
        push_id_list(&mut q, &media_ids);
        q.build().execute(&mut *tx).await?;
    }
    if album.cover_media_id.is_some_and(|c| media_ids.contains(&c)) {
        sqlx::query("UPDATE album SET cover_media_id=NULL WHERE album.id = ?")
            .bind(album_id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    let mut c = state.pool().acquire().await?;
    Ok(Json(read_album(&mut c, album_id).await?))
}

/// `GET /api/albums/{album_id}/media?cursor=&limit=50`: present media,
/// newest capture first.
pub async fn list_album_media(
    State(state): State<Arc<AppState>>,
    UrlPath(album_id): UrlPath<String>,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<CursorPage<MediaPreview>>> {
    let q = QueryMap::parse(query.as_deref());
    let mut checks = Checks::new();
    let album_id = checks.path_int("album_id", &album_id);
    let cursor = q.get("cursor").map(str::to_owned);
    let limit = checks.query_int_in(&q, "limit", 50, Some(1), Some(200));
    checks.finish()?;
    let (album_id, limit) = (album_id.unwrap_or_default(), limit.unwrap_or(50));
    {
        let mut c = state.pool().acquire().await?;
        if album_row(&mut c, album_id).await?.is_none() {
            return Err(album_not_found());
        }
    }
    preview_page(
        &state,
        "FROM media JOIN albummedialink ON albummedialink.media_id = media.id WHERE ",
        |q| {
            q.push("albummedialink.album_id = ")
                .push_bind(album_id)
                .push(" AND media.processing_error IS NULL AND media.missing_since IS NULL");
        },
        &NEWEST_FIRST,
        cursor.as_deref(),
        limit,
        "",
    )
    .await
}
