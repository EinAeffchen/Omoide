//! Explicit preview diagnostics/recovery without changing the Python API shapes.
use std::{path::Path, sync::Arc};

use axum::{
    Json,
    extract::{Path as UrlPath, State},
};
use omoide_types::{PreviewState, PreviewStatus};

use crate::{
    error::{ApiError, ApiResult},
    state::AppState,
};

type Row = (String, Option<String>, Option<String>);

async fn media(pool: &omoide_db::SqlitePool, id: i64) -> ApiResult<Row> {
    sqlx::query_as("SELECT path, thumbnail_path, processing_error FROM media WHERE id = ?")
        .bind(id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| ApiError::not_found("Media not found"))
}

// Keep independent processor errors in the existing compatible nullable text
// column. A tagged suffix can be removed after recovery without clearing them.
const PREVIEW_MARKER: &str = "\n[Preview] ";
fn split_error(error: Option<&str>) -> (Option<&str>, Option<&str>) {
    let Some(error) = error.filter(|e| !e.is_empty()) else {
        return (None, None);
    };
    if let Some((other, preview)) = error.split_once(PREVIEW_MARKER) {
        return (Some(other).filter(|s| !s.is_empty()), Some(preview));
    }
    if error.starts_with("Preview: ")
        || error.starts_with("Unable to save thumbnail:")
        || error.starts_with("Unexpected error generating thumbnail:")
        || error.starts_with("Unable to read image:")
        || error.starts_with("Unexpected ffmpeg error:")
        || error.starts_with("ffmpeg failed to generate thumbnail:")
        || error == "ffmpeg timed out while generating thumbnail"
        || error == "Thumbnail file was not created"
        || error == "ffmpeg did not produce a thumbnail file"
        || error == "File is not a valid image"
    {
        (None, Some(error))
    } else {
        (Some(error), None)
    }
}

fn status(thumb_dir: &Path, row: Row) -> PreviewStatus {
    let (path, thumbnail_path, error) = row;
    let original_exists = Path::new(&path).is_file();
    let preview_exists = thumbnail_path
        .as_ref()
        .is_some_and(|p| thumb_dir.join(p).is_file());
    let (_, preview_error) = split_error(error.as_deref());
    let state = if !original_exists {
        PreviewState::OriginalMissing
    } else if preview_error.is_some() {
        PreviewState::PreviewFailed
    } else if preview_exists {
        PreviewState::Ready
    } else {
        PreviewState::PreviewMissing
    };
    PreviewStatus {
        state,
        original_exists,
        preview_exists,
        thumbnail_path,
        error,
    }
}

pub async fn get(
    State(state): State<Arc<AppState>>,
    UrlPath(id): UrlPath<i64>,
) -> ApiResult<Json<PreviewStatus>> {
    let pool = state.pool();
    let thumb_dir = state.settings().general.thumb_dir();
    Ok(Json(status(&thumb_dir, media(&pool, id).await?)))
}

pub async fn retry(
    State(state): State<Arc<AppState>>,
    UrlPath(id): UrlPath<i64>,
) -> ApiResult<Json<PreviewStatus>> {
    // Bound blocking decodes and serialize repeated clicks. The pool/settings
    // snapshots keep all work on the profile on which the request started.
    let _permit = state
        .preview_gate
        .acquire()
        .await
        .map_err(ApiError::internal)?;
    crate::presentation::ensure_writable(&state)?;
    let pool = state.pool();
    let ctx = state.context();
    let thumb_dir = ctx.thumb_dir();
    let row = media(&pool, id).await?;
    if !Path::new(&row.0).is_file() {
        return Ok(Json(status(&thumb_dir, row)));
    }
    let path = std::path::PathBuf::from(&row.0);
    let result = tokio::task::spawn_blocking(move || {
        omoide_media::thumbnails::generate_thumbnail(
            ctx.ffmpeg.as_deref().unwrap_or(Path::new("ffmpeg")),
            &ctx.thumb_dir(),
            ctx.settings.general.thumb_dir_folder_size.max(1) as u64,
            id,
            &path,
            ctx.is_video_path(&path),
            ctx.settings.scan.auto_rotate,
        )
    })
    .await
    .map_err(ApiError::internal)?;
    // Re-read under the write transaction after decoding: another processor may
    // have recorded an independent error while the blocking work was running.
    let mut tx = pool.begin().await?;
    let current: Option<String> =
        sqlx::query_scalar("SELECT processing_error FROM media WHERE id = ?")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| ApiError::not_found("Media not found"))?;
    let (other, _) = split_error(current.as_deref());
    match result {
        Ok(rel) => {
            sqlx::query("UPDATE media SET thumbnail_path = ?, processing_error = ? WHERE id = ?")
                .bind(rel)
                .bind(other)
                .bind(id)
                .execute(&mut *tx)
                .await?;
        }
        Err(error) => {
            let error = match other {
                Some(other) => format!("{other}{PREVIEW_MARKER}{error}"),
                None => format!("Preview: {error}"),
            };
            sqlx::query("UPDATE media SET processing_error = ? WHERE id = ?")
                .bind(error)
                .bind(id)
                .execute(&mut *tx)
                .await?;
        }
    }
    tx.commit().await?;
    let row =
        sqlx::query_as("SELECT path, thumbnail_path, processing_error FROM media WHERE id = ?")
            .bind(id)
            .fetch_optional(&pool)
            .await?
            .ok_or_else(|| ApiError::not_found("Media not found"))?;
    Ok(Json(status(&thumb_dir, row)))
}
