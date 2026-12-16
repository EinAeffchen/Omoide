//! `app/api/tags.py`: listing, creating and deleting tags, and putting
//! them on media and persons.

use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path as UrlPath, RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use omoide_db::repo::{tagging::remove_unused_tag, utc_now};
use omoide_tasks::sidecars::sync_sidecar;
use serde::Serialize;
use sqlx::SqliteConnection;

use crate::body::Body;
use crate::error::{ApiError, ApiResult};
use crate::models::{CursorPage, TagRead, TagSimple, tag_reads, tag_search_reads};
use crate::pagination::{KeyKind, Page, SortKey, paginate};
use crate::params::{Checks, QueryMap};
use crate::routes::person::{person_exists, person_not_found};
use crate::routes::{no_content, with_session};
use crate::state::AppState;

fn tag_not_found() -> ApiError {
    ApiError::not_found("Tag not found")
}

/// The `Tag` table row as `POST /api/tags/` returns it (the recorded key
/// order: `name`, then `id`).
#[derive(Debug, Serialize)]
pub struct TagModel {
    pub name: String,
    pub id: i64,
}

/// Two integer path parameters, validated in declaration order.
fn path_ids(a: (&str, &str), b: (&str, &str)) -> ApiResult<(i64, i64)> {
    let mut checks = Checks::new();
    let first = checks.path_int(a.0, a.1);
    let second = checks.path_int(b.0, b.1);
    checks.finish()?;
    Ok((first.unwrap_or_default(), second.unwrap_or_default()))
}

fn tag_path_id(raw: &str) -> ApiResult<i64> {
    let mut checks = Checks::new();
    let id = checks.path_int("tag_id", raw);
    checks.finish()?;
    Ok(id.unwrap_or_default())
}

async fn media_exists(c: &mut SqliteConnection, media_id: i64) -> sqlx::Result<bool> {
    let id: Option<i64> = sqlx::query_scalar("SELECT media.id FROM media WHERE media.id = ?")
        .bind(media_id)
        .fetch_optional(c)
        .await?;
    Ok(id.is_some())
}

async fn tag_simple(c: &mut SqliteConnection, tag_id: i64) -> sqlx::Result<Option<TagSimple>> {
    sqlx::query_as("SELECT tag.id, tag.name FROM tag WHERE tag.id = ?")
        .bind(tag_id)
        .fetch_optional(c)
        .await
}

/// `record_tag_feedback` (`app/tagging_service.py`): an explicit accept or
/// reject, `updated_at` now (UTC, F136).
pub async fn record_tag_feedback(
    c: &mut SqliteConnection,
    media_id: i64,
    tag_id: i64,
    accepted: bool,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO mediatagfeedback (media_id, tag_id, accepted, updated_at) \
         VALUES (?, ?, ?, ?) ON CONFLICT (media_id, tag_id) DO UPDATE SET \
         accepted = excluded.accepted, updated_at = excluded.updated_at",
    )
    .bind(media_id)
    .bind(tag_id)
    .bind(accepted)
    .bind(utc_now())
    .execute(c)
    .await?;
    Ok(())
}

/// Writes the sidecars of `media_ids` after the change was committed. A
/// failure is logged (Python answers 500 and rolls back, F160).
async fn sync_sidecars(state: &Arc<AppState>, media_ids: Vec<i64>) -> ApiResult<()> {
    if media_ids.is_empty() || !state.settings().general.write_xmp_sidecars {
        return Ok(());
    }
    with_session(state, move |s, ctx| {
        for media_id in media_ids {
            if let Err(e) = sync_sidecar(ctx, s, media_id) {
                tracing::warn!("Could not write the XMP sidecar of media {media_id}: {e}");
            }
        }
        Ok(())
    })
    .await
}

pub(super) fn tag_sort(q: &QueryMap, checks: &mut Checks) -> String {
    checks
        .query_literal(
            q,
            "sort",
            &[
                "newest",
                "oldest",
                "name_asc",
                "name_desc",
                "usage_desc",
                "usage_asc",
            ],
            "newest",
        )
        .unwrap_or_default()
}

/// The gallery and search use the same total order, including across page boundaries.
pub(super) fn tag_page<'a>(sort: &'a str, cursor: Option<&'a str>, limit: i64) -> Page<'a> {
    const ID: SortKey = SortKey::new("tag.id", true, KeyKind::Int);
    const NEWEST: SortKey = SortKey::new("tag.id", false, KeyKind::Int);
    const NAME: SortKey = SortKey::new("lower(tag.name)", true, KeyKind::Text);
    const USES: &str = "((SELECT count(*) FROM mediataglink WHERE tag_id = tag.id)
                       + (SELECT count(*) FROM persontaglink WHERE tag_id = tag.id))";
    const MOST: SortKey = SortKey::new(USES, false, KeyKind::Int);
    const LEAST: SortKey = SortKey::new(USES, true, KeyKind::Int);
    let keys: &[SortKey] = match sort {
        "oldest" => &[ID],
        "name_asc" => &[NAME, ID],
        "name_desc" => &[
            SortKey {
                ascending: false,
                ..NAME
            },
            NEWEST,
        ],
        "usage_desc" => &[MOST, NAME, ID],
        "usage_asc" => &[LEAST, NAME, ID],
        _ => &[NEWEST],
    };
    Page {
        keys,
        cursor,
        limit,
        // Existing newest-first cursors have an empty sort identifier.
        tag: if sort == "newest" { "" } else { sort },
    }
}

/// `GET /api/tags/?sort=&limit=&cursor=`: newest first by default. Gallery
/// previews return counts and a bounded collage even for heavily used tags.
pub async fn list_tags(
    State(state): State<Arc<AppState>>,
    RawQuery(query): RawQuery,
) -> ApiResult<Response> {
    let q = QueryMap::parse(query.as_deref());
    let mut checks = Checks::new();
    let limit = checks.query_int(&q, "limit").unwrap_or(50);
    let sort = tag_sort(&q, &mut checks);
    let previews = checks.query_bool(&q, "previews").unwrap_or(false);
    let cursor = q.get("cursor").map(str::to_string);
    checks.finish()?;
    let mut c = state.pool().acquire().await?;
    let (tags, next_cursor) = paginate::<TagSimple>(
        &mut c,
        "tag.id, tag.name",
        "FROM tag WHERE 1",
        |_| {},
        tag_page(&sort, cursor.as_deref(), limit),
    )
    .await?;
    if previews {
        let items = tag_search_reads(&mut c, &tags).await?;
        return Ok(Json(CursorPage { items, next_cursor }).into_response());
    }
    let items = tag_reads(&mut c, &tags).await?;
    Ok(Json(CursorPage { items, next_cursor }).into_response())
}

/// `POST /api/tags/` (`name` embedded): the tag with the lowercased name,
/// created when missing; 201 either way.
pub async fn create_tag(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    bytes: Bytes,
) -> ApiResult<Response> {
    let mut checks = Checks::new();
    let body = Body::parse_embedded(&headers, &bytes)?;
    let name = body.str(&mut checks, "name");
    checks.finish()?;
    // `str.lower`: full case mapping with the final-sigma rule, like Rust's
    let name = name.unwrap_or_default().to_lowercase();
    let mut c = state.pool().acquire().await?;
    let existing: Option<i64> = sqlx::query_scalar("SELECT tag.id FROM tag WHERE tag.name = ?")
        .bind(&name)
        .fetch_optional(&mut *c)
        .await?;
    let id = match existing {
        Some(id) => id,
        None => sqlx::query("INSERT INTO tag (name) VALUES (?)")
            .bind(&name)
            .execute(&mut *c)
            .await?
            .last_insert_rowid(),
    };
    Ok((StatusCode::CREATED, Json(TagModel { name, id })).into_response())
}

/// `GET /api/tags/{tag_id}`: the tag with its media and persons.
pub async fn get_tag(
    State(state): State<Arc<AppState>>,
    UrlPath(tag_id): UrlPath<String>,
) -> ApiResult<Json<TagRead>> {
    let tag_id = tag_path_id(&tag_id)?;
    let mut c = state.pool().acquire().await?;
    let Some(tag) = tag_simple(&mut c, tag_id).await? else {
        return Err(tag_not_found());
    };
    let mut reads = tag_reads(&mut c, &[tag]).await?;
    Ok(Json(reads.remove(0)))
}

/// `DELETE /api/tags/{tag_id}`: the tag, its links and feedback (204 also
/// for an unknown id); the sidecars of its media are rewritten.
pub async fn remove_tag(
    State(state): State<Arc<AppState>>,
    UrlPath(tag_id): UrlPath<String>,
) -> ApiResult<Response> {
    let tag_id = tag_path_id(&tag_id)?;
    let mut tx = state.pool().begin().await?;
    let affected: Vec<i64> = sqlx::query_scalar(
        "SELECT mediataglink.media_id FROM mediataglink WHERE mediataglink.tag_id = ?",
    )
    .bind(tag_id)
    .fetch_all(&mut *tx)
    .await?;
    for sql in [
        "DELETE FROM mediataglink WHERE mediataglink.tag_id = ?",
        "DELETE FROM mediatagfeedback WHERE mediatagfeedback.tag_id = ?",
        "DELETE FROM persontaglink WHERE persontaglink.tag_id = ?",
    ] {
        sqlx::query(sql).bind(tag_id).execute(&mut *tx).await?;
    }
    sqlx::query("DELETE FROM tag WHERE tag.id = ?")
        .bind(tag_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    sync_sidecars(&state, affected).await?;
    Ok(no_content())
}

/// `POST /api/tags/media/{media_id}/{tag_id}` (`attach_tag_to_media`
/// without a score): a manual tag, recorded as accepted feedback. An
/// existing link loses its auto score and source (no sidecar write then).
pub async fn add_tag_to_media(
    State(state): State<Arc<AppState>>,
    UrlPath((media_id, tag_id)): UrlPath<(String, String)>,
) -> ApiResult<Response> {
    let (media_id, tag_id) = path_ids(("media_id", &media_id), ("tag_id", &tag_id))?;
    let mut tx = state.pool().begin().await?;
    if !media_exists(&mut tx, media_id).await? {
        return Err(ApiError::not_found("Media not found"));
    }
    if tag_simple(&mut tx, tag_id).await?.is_none() {
        return Err(tag_not_found());
    }
    let existing: Option<i64> = sqlx::query_scalar(
        "SELECT mediataglink.media_id FROM mediataglink \
         WHERE mediataglink.tag_id = ? AND mediataglink.media_id = ?",
    )
    .bind(tag_id)
    .bind(media_id)
    .fetch_optional(&mut *tx)
    .await?;
    record_tag_feedback(&mut tx, media_id, tag_id, true).await?;
    if existing.is_some() {
        sqlx::query(
            "UPDATE mediataglink SET auto_score=NULL, auto_source=NULL \
             WHERE mediataglink.media_id = ? AND mediataglink.tag_id = ?",
        )
        .bind(media_id)
        .bind(tag_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        return Ok(no_content());
    }
    sqlx::query("INSERT INTO mediataglink (media_id, tag_id, auto_score, auto_source) VALUES (?, ?, NULL, NULL)")
        .bind(media_id)
        .bind(tag_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    sync_sidecars(&state, vec![media_id]).await?;
    Ok(no_content())
}

/// `DELETE /api/tags/media/{media_id}/{tag_id}`: removes the link and
/// records the rejection, so auto tagging won't put it back.
pub async fn remove_tag_from_media(
    State(state): State<Arc<AppState>>,
    UrlPath((media_id, tag_id)): UrlPath<(String, String)>,
) -> ApiResult<Response> {
    let (media_id, tag_id) = path_ids(("media_id", &media_id), ("tag_id", &tag_id))?;
    let mut tx = state.pool().begin_with("BEGIN IMMEDIATE").await?;
    if !media_exists(&mut tx, media_id).await? || tag_simple(&mut tx, tag_id).await?.is_none() {
        return Err(ApiError::not_found("Media or tag not found"));
    }
    record_tag_feedback(&mut tx, media_id, tag_id, false).await?;
    let removed = sqlx::query(
        "DELETE FROM mediataglink WHERE mediataglink.media_id = ? AND mediataglink.tag_id = ?",
    )
    .bind(media_id)
    .bind(tag_id)
    .execute(&mut *tx)
    .await?;
    if removed.rows_affected() > 0 {
        remove_unused_tag(&mut tx, tag_id).await?;
    }
    tx.commit().await?;
    sync_sidecars(&state, vec![media_id]).await?;
    Ok(no_content())
}

/// `POST /api/tags/person/{person_id}/{tag_id}`. An existing link is kept.
pub async fn add_tag_to_person(
    State(state): State<Arc<AppState>>,
    UrlPath((person_id, tag_id)): UrlPath<(String, String)>,
) -> ApiResult<Response> {
    let (person_id, tag_id) = path_ids(("person_id", &person_id), ("tag_id", &tag_id))?;
    let mut tx = state.pool().begin_with("BEGIN IMMEDIATE").await?;
    if !person_exists(&mut tx, person_id).await? {
        return Err(person_not_found());
    }
    if tag_simple(&mut tx, tag_id).await?.is_none() {
        return Err(tag_not_found());
    }
    sqlx::query("INSERT INTO persontaglink (person_id, tag_id) VALUES (?, ?) ON CONFLICT(person_id, tag_id) DO NOTHING")
        .bind(person_id)
        .bind(tag_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(no_content())
}

/// `DELETE /api/tags/person/{person_id}/{tag_id}` (204 also without a link).
pub async fn remove_tag_from_person(
    State(state): State<Arc<AppState>>,
    UrlPath((person_id, tag_id)): UrlPath<(String, String)>,
) -> ApiResult<Response> {
    let (person_id, tag_id) = path_ids(("person_id", &person_id), ("tag_id", &tag_id))?;
    let mut tx = state.pool().begin_with("BEGIN IMMEDIATE").await?;
    if !person_exists(&mut tx, person_id).await? {
        return Err(person_not_found());
    }
    if tag_simple(&mut tx, tag_id).await?.is_none() {
        return Err(tag_not_found());
    }
    let removed = sqlx::query(
        "DELETE FROM persontaglink WHERE persontaglink.person_id = ? AND persontaglink.tag_id = ?",
    )
    .bind(person_id)
    .bind(tag_id)
    .execute(&mut *tx)
    .await?;
    if removed.rows_affected() > 0 {
        remove_unused_tag(&mut tx, tag_id).await?;
    }
    tx.commit().await?;
    Ok(no_content())
}
