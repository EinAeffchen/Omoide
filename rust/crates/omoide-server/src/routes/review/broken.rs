//! `app/api/broken.py`: media that could not be processed, resolving them
//! and retrying their thumbnails.

use std::path::Path;
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use omoide_config::pypath::parent_str;
use omoide_media::thumbnails::generate_thumbnail;
use serde_json::{Value, json};
use sqlx::{QueryBuilder, Sqlite};

use super::{ACTIONS, Filter, ReviewPage, resolve_media_action, review_rows};
use crate::body::Body;
use crate::error::{ApiError, ApiResult};
use crate::pagination::{KeyKind, SortKey};
use crate::params::{Checks, QueryMap};
use crate::pyjson::utc_dt;
use crate::routes::with_session;
use crate::state::AppState;

/// `_RETRY_BATCH_LIMIT`.
const RETRY_BATCH_LIMIT: i64 = 25;
const NOT_FOUND: &str = "No matching broken media found.";

fn broken_filter() -> Filter {
    Arc::new(|q: &mut QueryBuilder<Sqlite>| {
        q.push("media.processing_error IS NOT NULL");
    })
}

/// `GET /api/broken?cursor=&limit=50`: newest first.
pub async fn list_broken_media(
    State(state): State<Arc<AppState>>,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<ReviewPage>> {
    let q = QueryMap::parse(query.as_deref());
    let mut checks = Checks::new();
    let cursor = q.get("cursor").map(str::to_owned);
    let limit = checks.query_int_in(&q, "limit", 50, Some(1), Some(200));
    checks.finish()?;
    const KEYS: [SortKey; 1] = [SortKey::new("media.id", false, KeyKind::Int)];
    let (total, rows, next_cursor) = review_rows(
        &state,
        &broken_filter(),
        &KEYS,
        cursor.as_deref(),
        limit.unwrap_or(50),
    )
    .await?;
    let items = rows
        .iter()
        .map(|m| {
            json!({
                "id": m.id,
                "path": m.path,
                "filename": m.filename,
                "size": m.size.unwrap_or(0),
                "processing_error": m.processing_error.clone().unwrap_or_default(),
                "parent_directory": parent_str(&m.path, cfg!(windows)),
                "thumbnail_path": m.thumbnail_path,
                "inserted_at": utc_dt(&m.inserted_at),
            })
        })
        .collect();
    Ok(Json(ReviewPage {
        items,
        next_cursor,
        total,
    }))
}

/// `POST /api/broken/resolve` (`BrokenResolveRequest`).
pub async fn resolve_broken(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    bytes: Bytes,
) -> ApiResult<Json<Value>> {
    let mut checks = Checks::new();
    let body = Body::parse(&headers, &bytes, &mut checks)?;
    let media_ids = body.int_list_or_empty(&mut checks, "media_ids");
    let select_all = body.bool_or(&mut checks, "select_all", false);
    let action = body.literal(&mut checks, "action", &ACTIONS);
    checks.finish()?;
    let removed = resolve_media_action(
        &state,
        action.unwrap_or_default(),
        &media_ids.unwrap_or_default(),
        select_all.unwrap_or(false),
        &broken_filter(),
        NOT_FOUND,
    )
    .await?;
    Ok(Json(json!({"removed": removed})))
}

/// `POST /api/broken/retry` (`BrokenRetryRequest`): new thumbnails for up
/// to 25 broken media (lowest id first); a success clears the error and
/// resets the processing flags and scenes.
pub async fn retry_broken(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    bytes: Bytes,
) -> ApiResult<Json<Value>> {
    let mut checks = Checks::new();
    let body = Body::parse(&headers, &bytes, &mut checks)?;
    let media_ids = body.int_list_or_empty(&mut checks, "media_ids");
    let select_all = body.bool_or(&mut checks, "select_all", false);
    checks.finish()?;
    let media_ids = media_ids.unwrap_or_default();
    let push_where = |q: &mut QueryBuilder<Sqlite>| {
        if select_all != Some(true) {
            q.push("media.id IN (");
            let mut list = q.separated(", ");
            for id in &media_ids {
                list.push_bind(*id);
            }
            q.push(") AND ");
        }
        q.push("media.processing_error IS NOT NULL");
    };
    if select_all != Some(true) && media_ids.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "No media IDs provided.",
        ));
    }
    let mut c = state.pool().acquire().await?;
    let mut q = QueryBuilder::new("SELECT count(media.id) AS count_1 FROM media WHERE ");
    push_where(&mut q);
    let total: i64 = q.build_query_scalar().fetch_one(&mut *c).await?;
    let mut q =
        QueryBuilder::new("SELECT media.id, media.path, media.processing_error FROM media WHERE ");
    push_where(&mut q);
    q.push(" ORDER BY media.id ASC LIMIT ")
        .push_bind(RETRY_BATCH_LIMIT);
    let media: Vec<(i64, String, Option<String>)> = q.build_query_as().fetch_all(&mut *c).await?;
    drop(c);
    if media.is_empty() {
        return Err(ApiError::not_found(NOT_FOUND));
    }
    let retried = media.len() as i64;
    let (cleared, still_broken) = with_session(&state, move |s, ctx| {
        let (mut cleared, mut still_broken) = (0i64, 0i64);
        let ffmpeg = ctx.ffmpeg.clone().unwrap_or_else(|| "ffmpeg".into());
        let folder_size = ctx.settings.general.thumb_dir_folder_size.max(1) as u64;
        for (id, path, old_error) in media {
            let file = Path::new(&path);
            let result = generate_thumbnail(
                &ffmpeg,
                &ctx.thumb_dir(),
                folder_size,
                id,
                file,
                ctx.is_video_path(file),
                ctx.settings.scan.auto_rotate,
            );
            match result {
                Ok(thumb) => {
                    s.tx(move |c| {
                        Box::pin(async move {
                            sqlx::query(
                                "UPDATE media SET thumbnail_path=?, processing_error=NULL, \
                                 extracted_scenes=0, faces_extracted=0, ran_auto_tagging=0, \
                                 embeddings_created=0, laplacian_score=NULL WHERE media.id = ?",
                            )
                            .bind(thumb)
                            .bind(id)
                            .execute(&mut *c)
                            .await?;
                            sqlx::query("DELETE FROM scene_embeddings WHERE media_id = ?")
                                .bind(id)
                                .execute(&mut *c)
                                .await?;
                            sqlx::query("DELETE FROM scene WHERE scene.media_id = ?")
                                .bind(id)
                                .execute(&mut *c)
                                .await?;
                            Ok(())
                        })
                    })?;
                    cleared += 1;
                }
                Err(error) => {
                    let error = Some(error).filter(|e| !e.is_empty()).or(old_error);
                    s.tx(move |c| {
                        Box::pin(async move {
                            sqlx::query("UPDATE media SET processing_error=? WHERE media.id = ?")
                                .bind(error)
                                .bind(id)
                                .execute(&mut *c)
                                .await?;
                            Ok(())
                        })
                    })?;
                    still_broken += 1;
                }
            }
        }
        Ok((cleared, still_broken))
    })
    .await?;
    Ok(Json(json!({
        "retried": retried,
        "cleared": cleared,
        "still_broken": still_broken,
        "remaining": (total - retried).max(0),
    })))
}
