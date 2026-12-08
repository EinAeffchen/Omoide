//! `app/api/processors.py`: a processor's stored output for one media, and
//! the on-demand conversion of one video.

use std::path::Path;
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path as UrlPath, State};
use axum::http::{HeaderMap, StatusCode};
use omoide_config::VideoConversionMode;
use omoide_tasks::conversion::run_convert_media;
use serde_json::{Value, json};

use crate::body::Body;
use crate::error::{ApiError, ApiResult};
use crate::launch::create_and_run_task;
use crate::models::{FaceRow, ProcessingTask, TagSimple, exif_of, faces_where, media_tags};
use crate::params::Checks;
use crate::state::AppState;

/// `GET /api/media/{media_id}/processors/{processor_name}`: what each
/// processor's `get_results` returns.
pub async fn get_processor(
    State(state): State<Arc<AppState>>,
    UrlPath((media_id, name)): UrlPath<(String, String)>,
) -> ApiResult<Json<Value>> {
    let mut checks = Checks::new();
    let media_id = checks.path_int("media_id", &media_id);
    checks.finish()?;
    let media_id = media_id.unwrap_or_default();
    let mut c = state.pool().acquire().await?;
    let value = match name.as_str() {
        "blur" => {
            let score: Option<Option<f64>> =
                sqlx::query_scalar("SELECT laplacian_score FROM media WHERE media.id = ?")
                    .bind(media_id)
                    .fetch_optional(&mut *c)
                    .await?;
            match score.flatten() {
                Some(s) => json!({ "laplacian_score": s }),
                None => json!({}),
            }
        }
        "exif" => {
            serde_json::to_value(exif_of(&mut c, media_id).await?).map_err(ApiError::internal)?
        }
        "embedding_extractor" => {
            let tag: Option<TagSimple> = sqlx::query_as(
                "SELECT tag.id, tag.name FROM tag \
                 JOIN mediataglink AS mediataglink_1 ON tag.id = mediataglink_1.tag_id \
                 JOIN media ON media.id = mediataglink_1.media_id WHERE media.id = ?",
            )
            .bind(media_id)
            .fetch_optional(&mut *c)
            .await?;
            serde_json::to_value(tag).map_err(ApiError::internal)?
        }
        "faces" => {
            let faces = faces_where(&mut c, "face.media_id = ?", media_id).await?;
            serde_json::to_value(faces.iter().map(FaceRow::model).collect::<Vec<_>>())
                .map_err(ApiError::internal)?
        }
        "auto_tagger" => {
            let exists: Option<i64> = sqlx::query_scalar("SELECT id FROM media WHERE id = ?")
                .bind(media_id)
                .fetch_optional(&mut *c)
                .await?;
            let tags = match exists {
                Some(_) => media_tags(&mut c, media_id).await?,
                None => Vec::new(),
            };
            serde_json::to_value(tags).map_err(ApiError::internal)?
        }
        _ => return Err(ApiError::not_found(format!("Processor {name} not found"))),
    };
    Ok(Json(value))
}

/// `POST /api/media/{media_id}/converter`: converts one video into a
/// browser-playable MP4 (`mode` keeps or replaces the original).
pub async fn start_conversion(
    State(state): State<Arc<AppState>>,
    UrlPath(media_id): UrlPath<String>,
    headers: HeaderMap,
    bytes: Bytes,
) -> ApiResult<Json<ProcessingTask>> {
    let mut checks = Checks::new();
    let media_id = checks.path_int("media_id", &media_id);
    let body = Body::parse(&headers, &bytes, &mut checks)?;
    let mode = body.literal(&mut checks, "mode", &["keep_original", "replace_original"]);
    checks.finish()?;
    let media_id = media_id.unwrap_or_default();
    let mode = if mode.as_deref() == Some("replace_original") {
        VideoConversionMode::ReplaceOriginal
    } else {
        VideoConversionMode::KeepOriginal
    };
    let pool = state.pool();
    let path: Option<String> = sqlx::query_scalar("SELECT path FROM media WHERE id = ?")
        .bind(media_id)
        .fetch_optional(&pool)
        .await?;
    let Some(path) = path else {
        return Err(ApiError::not_found("Media not found"));
    };
    if mode == VideoConversionMode::ReplaceOriginal
        && let Err(e) = state
            .settings()
            .general
            .ensure_media_path_writable(Path::new(&path))
    {
        return Err(ApiError::forbidden(e.to_string()));
    }
    // create_and_run_task would hand back a running conversion of another
    // video, so refuse instead of silently reusing it.
    let running: Option<String> = sqlx::query_scalar(
        "SELECT processingtask.id FROM processingtask \
         WHERE processingtask.task_type = 'convert_media' AND processingtask.status = 'running'",
    )
    .fetch_optional(&pool)
    .await?;
    if running.is_some() {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Another video conversion is still running.",
        ));
    }
    let task = create_and_run_task(
        &state,
        &headers,
        "convert_media",
        Box::new(move |s, ctx, task_id| run_convert_media(s, ctx, task_id, media_id, mode)),
    )
    .await?;
    Ok(Json(task))
}
