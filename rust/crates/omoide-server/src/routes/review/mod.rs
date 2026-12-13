//! The review pages: `app/api/{blur, nopersons, untagged, shortvideos,
//! lowresolution, noexifdate, broken, missing, duplicates}.py` and the
//! shared resolve handler (`app/api/_resolve.py`).

use std::path::Path;
use std::sync::Arc;

use axum::http::StatusCode;
use omoide_db::repo::duplicates::blacklist;
use omoide_tasks::media_processing::{TaskError, delete_record};
use omoide_tasks::processor::Context;
use omoide_tasks::session::Session;
use serde::Serialize;
use serde_json::Value;
use sqlx::{QueryBuilder, Sqlite};

use crate::error::{ApiError, ApiResult};
use crate::pagination::{Page, SortKey, paginate};
use crate::routes::with_session;
use crate::state::AppState;

pub mod broken;
pub mod duplicates;
pub mod missing;
pub mod simple;

/// The actions of the resolve endpoints.
pub const ACTIONS: [&str; 3] = ["DELETE_FILES", "DELETE_RECORDS", "BLACKLIST_RECORDS"];

/// A `WHERE` condition on `media` (pushed with its binds), reused for the
/// count, the page and the resolve.
pub type Filter = Arc<dyn Fn(&mut QueryBuilder<Sqlite>) + Send + Sync>;

/// `media.duration` for `media_type` "image"/"video" (anything else: all).
pub fn push_media_type(q: &mut QueryBuilder<Sqlite>, media_type: Option<&str>) {
    match media_type {
        Some("image") => {
            q.push(" AND media.duration IS NULL");
        }
        Some("video") => {
            q.push(" AND media.duration IS NOT NULL");
        }
        _ => {}
    }
}

/// The `media` columns the review items read.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ReviewRow {
    pub id: i64,
    pub filename: String,
    pub path: String,
    pub size: Option<i64>,
    pub thumbnail_path: Option<String>,
    pub laplacian_score: Option<f64>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub duration: Option<f64>,
    pub inserted_at: String,
    pub faces_extracted: bool,
    pub missing_since: Option<String>,
    pub missing_confirmed: bool,
    pub processing_error: Option<String>,
}

pub const REVIEW_COLUMNS: &str = "media.id, media.filename, media.path, media.size, \
     media.thumbnail_path, media.laplacian_score, media.width, media.height, media.duration, \
     media.inserted_at, media.faces_extracted, media.missing_since, media.missing_confirmed, \
     media.processing_error";

/// A review page: `items`, `next_cursor`, `total`.
#[derive(Debug, Serialize)]
pub struct ReviewPage {
    pub items: Vec<Value>,
    pub next_cursor: Option<String>,
    pub total: i64,
}

/// `count_rows(session, Media.id, filter)`.
pub async fn count_rows(c: &mut sqlx::SqliteConnection, filter: &Filter) -> sqlx::Result<i64> {
    let mut q = QueryBuilder::new("SELECT count(media.id) AS count_1 FROM media WHERE ");
    filter(&mut q);
    q.build_query_scalar().fetch_one(c).await
}

/// The total and one page of `media` matching `filter`.
pub async fn review_rows(
    state: &AppState,
    filter: &Filter,
    keys: &[SortKey],
    cursor: Option<&str>,
    limit: i64,
) -> ApiResult<(i64, Vec<ReviewRow>, Option<String>)> {
    let mut c = state.pool().acquire().await?;
    let total = count_rows(&mut c, filter).await?;
    let f = filter.clone();
    let (rows, next) = paginate::<ReviewRow>(
        &mut c,
        REVIEW_COLUMNS,
        "FROM media WHERE ",
        move |q| f(q),
        Page {
            keys,
            cursor,
            limit,
            tag: "",
        },
    )
    .await?;
    Ok((total, rows, next))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileRemoval {
    Deleted,
    Missing,
    ReadOnly,
    Failed,
}

/// Remove the original before removing its record. Failed or prohibited
/// filesystem operations leave the record available for another resolution.
pub(crate) fn delete_media_file(
    ctx: &Context,
    s: &mut Session,
    media_id: i64,
    path: &str,
    thumbnail_path: Option<&str>,
) -> Result<FileRemoval, TaskError> {
    let original = Path::new(path);
    if let Err(e) = ctx.settings.general.ensure_media_path_writable(original) {
        tracing::warn!("Skipping delete for media id={media_id}: {e}");
        return Ok(FileRemoval::ReadOnly);
    }
    let outcome = match std::fs::remove_file(original) {
        Ok(()) => FileRemoval::Deleted,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => FileRemoval::Missing,
        Err(e) => {
            tracing::warn!(path = %original.display(), %e, "Failed to delete original file");
            return Ok(FileRemoval::Failed);
        }
    };
    if delete_record(ctx, s, media_id)? && thumbnail_path.is_none_or(str::is_empty) {
        omoide_tasks::media_processing::cleanup_deleted_files(vec![
            ctx.thumb_dir().join(format!("{media_id}.jpg")),
        ]);
    }
    Ok(outcome)
}

/// Blacklists the path (once) and deletes the record.
pub fn blacklist_record(
    ctx: &Context,
    s: &mut Session,
    media_id: i64,
    path: &str,
) -> Result<(), TaskError> {
    let path = path.to_owned();
    s.run(move |c| Box::pin(async move { blacklist(c, &path).await }))?;
    delete_record(ctx, s, media_id)?;
    Ok(())
}

/// Applies a resolve action to the media; returns how many were handled
/// (read-only files skipped by `DELETE_FILES` don't count).
pub fn apply_action(
    ctx: &Context,
    s: &mut Session,
    action: &str,
    media: &[(i64, String, Option<String>)],
) -> ApiResult<i64> {
    let mut processed = 0;
    for (id, path, thumb) in media {
        match action {
            "DELETE_FILES" => {
                let outcome = delete_media_file(ctx, s, *id, path, thumb.as_deref())
                    .map_err(ApiError::internal)?;
                if matches!(outcome, FileRemoval::ReadOnly | FileRemoval::Failed) {
                    continue;
                }
            }
            "DELETE_RECORDS" => {
                delete_record(ctx, s, *id).map_err(ApiError::internal)?;
            }
            _ => blacklist_record(ctx, s, *id, path).map_err(ApiError::internal)?,
        }
        processed += 1;
    }
    Ok(processed)
}

/// `resolve_media_action(..., filter_ids=True)`: every media matching the
/// filter, or the given ids that still match it.
pub async fn resolve_media_action(
    state: &Arc<AppState>,
    action: String,
    media_ids: &[i64],
    select_all: bool,
    filter: &Filter,
    not_found_detail: &str,
) -> ApiResult<i64> {
    if !ACTIONS.contains(&action.as_str()) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("Unknown action: {action}"),
        ));
    }
    let mut q =
        QueryBuilder::new("SELECT media.id, media.path, media.thumbnail_path FROM media WHERE ");
    if !select_all {
        if media_ids.is_empty() {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "No media IDs provided.",
            ));
        }
        q.push("media.id IN (");
        let mut list = q.separated(", ");
        for id in media_ids {
            list.push_bind(*id);
        }
        q.push(") AND ");
    }
    filter(&mut q);
    let media: Vec<(i64, String, Option<String>)> = {
        let mut c = state.pool().acquire().await?;
        q.build_query_as().fetch_all(&mut *c).await?
    };
    if media.is_empty() {
        return Err(ApiError::not_found(not_found_detail.to_owned()));
    }
    with_session(state, move |s, ctx| apply_action(ctx, s, &action, &media)).await
}
