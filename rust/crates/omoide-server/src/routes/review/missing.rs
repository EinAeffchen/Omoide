//! `app/api/missing.py`: media whose file disappeared, confirming their
//! deletion or clearing the flag.

use std::collections::HashMap;
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use omoide_config::pypath::parent_str;
use omoide_tasks::media_processing::delete_record;
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::{QueryBuilder, Sqlite};

use super::{Filter, review_rows};
use crate::body::Body;
use crate::error::{ApiError, ApiResult};
use crate::pagination::{KeyKind, SortKey};
use crate::params::{Checks, QueryMap};
use crate::pyjson::opt_utc_dt;
use crate::routes::with_session;
use crate::state::AppState;

/// `_base_conditions(include_confirmed, path_prefix)`.
fn conditions(include_confirmed: bool, path_prefix: Option<String>) -> Filter {
    Arc::new(move |q: &mut QueryBuilder<Sqlite>| {
        q.push("media.missing_since IS NOT NULL");
        if !include_confirmed {
            q.push(" AND media.missing_confirmed IS 0");
        }
        if let Some(prefix) = path_prefix.as_deref().filter(|p| !p.is_empty()) {
            let prefix = format!(
                "{}/",
                prefix.trim_end_matches(['/', '\\']).replace('\\', "/")
            );
            q.push(" AND substr(replace(media.path, '\\', '/'), 1, length(")
                .push_bind(prefix.clone())
                .push(")) = ")
                .push_bind(prefix);
            if cfg!(windows) {
                q.push(" COLLATE NOCASE");
            }
        }
    })
}

/// `MissingSummaryEntry`.
#[derive(Debug, Serialize)]
struct SummaryEntry {
    folder: String,
    count: i64,
}

/// `build_summary(paths, limit=25)`: the folders with the most missing
/// media (ties by name).
fn build_summary(paths: &[String]) -> Vec<SummaryEntry> {
    let mut counts: HashMap<String, i64> = HashMap::new();
    for p in paths {
        *counts.entry(parent_str(p, cfg!(windows))).or_default() += 1;
    }
    let mut items: Vec<(String, i64)> = counts.into_iter().collect();
    items.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    items
        .into_iter()
        .take(25)
        .map(|(folder, count)| SummaryEntry { folder, count })
        .collect()
}

/// `MissingMediaPage`.
#[derive(Debug, Serialize)]
pub struct MissingPage {
    items: Vec<Value>,
    next_cursor: Option<String>,
    total: i64,
    summary: Vec<SummaryEntry>,
}

/// `GET /api/missing/?limit=100&cursor=&path_prefix=&include_confirmed=false`.
pub async fn list_missing_media(
    State(state): State<Arc<AppState>>,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<MissingPage>> {
    let q = QueryMap::parse(query.as_deref());
    let mut checks = Checks::new();
    let limit = checks.query_int_in(&q, "limit", 100, Some(1), Some(200));
    let cursor = q.get("cursor").map(str::to_owned);
    let path_prefix = q.get("path_prefix").map(str::to_owned);
    let include_confirmed = checks.query_bool(&q, "include_confirmed");
    checks.finish()?;
    let filter = conditions(include_confirmed.unwrap_or(false), path_prefix);
    const KEYS: [SortKey; 2] = [
        SortKey::new("media.missing_since", false, KeyKind::DateTime),
        SortKey::new("media.id", false, KeyKind::Int),
    ];
    let (total, rows, next_cursor) = review_rows(
        &state,
        &filter,
        &KEYS,
        cursor.as_deref(),
        limit.unwrap_or(100),
    )
    .await?;
    let paths: Vec<String> = {
        let mut c = state.pool().acquire().await?;
        let mut sq = QueryBuilder::new("SELECT media.path FROM media WHERE ");
        filter(&mut sq);
        sq.build_query_scalar().fetch_all(&mut *c).await?
    };
    let items = rows
        .iter()
        .map(|m| {
            json!({
                "id": m.id,
                "path": m.path,
                "filename": m.filename,
                "size": m.size.unwrap_or(0),
                "missing_since": opt_utc_dt(m.missing_since.as_deref()),
                "missing_confirmed": m.missing_confirmed,
                "parent_directory": parent_str(&m.path, cfg!(windows)),
                "thumbnail_path": m.thumbnail_path,
            })
        })
        .collect();
    Ok(Json(MissingPage {
        items,
        next_cursor,
        total,
        summary: build_summary(&paths),
    }))
}

/// `MissingBulkActionRequest`, resolved to the target ids.
async fn target_ids(state: &AppState, headers: &HeaderMap, bytes: &[u8]) -> ApiResult<Vec<i64>> {
    let mut checks = Checks::new();
    let body = Body::parse(headers, bytes, &mut checks)?;
    let media_ids = body.int_list_or_empty(&mut checks, "media_ids");
    let select_all = body.bool_or(&mut checks, "select_all", false);
    let exclude_ids = body.int_list_or_empty(&mut checks, "exclude_ids");
    let path_prefix = body.opt_str(&mut checks, "path_prefix");
    let include_confirmed = body.bool_or(&mut checks, "include_confirmed", false);
    checks.finish()?;
    let media_ids = media_ids.unwrap_or_default();
    if !select_all.unwrap_or(false) {
        if media_ids.is_empty() {
            return Err(ApiError::new(StatusCode::BAD_REQUEST, "No media selected"));
        }
        return Ok(media_ids);
    }
    let filter = conditions(include_confirmed.unwrap_or(false), path_prefix.flatten());
    let exclude = exclude_ids.unwrap_or_default();
    let mut q = QueryBuilder::new("SELECT media.id FROM media WHERE ");
    filter(&mut q);
    if !exclude.is_empty() {
        q.push(" AND (media.id NOT IN (");
        let mut list = q.separated(", ");
        for id in &exclude {
            list.push_bind(*id);
        }
        q.push("))");
    }
    let mut c = state.pool().acquire().await?;
    Ok(q.build_query_scalar().fetch_all(&mut *c).await?)
}

/// The flagged media among `ids` (`missing_since` set or confirmed).
async fn flagged(state: &AppState, ids: &[i64]) -> ApiResult<Vec<i64>> {
    let mut q = QueryBuilder::new(
        "SELECT media.id, media.missing_since, media.missing_confirmed FROM media WHERE media.id IN (",
    );
    let mut list = q.separated(", ");
    for id in ids {
        list.push_bind(*id);
    }
    q.push(")");
    let mut c = state.pool().acquire().await?;
    let rows: Vec<(i64, Option<String>, bool)> = q.build_query_as().fetch_all(&mut *c).await?;
    Ok(rows
        .into_iter()
        .filter(|(_, since, confirmed)| since.is_some() || *confirmed)
        .map(|(id, _, _)| id)
        .collect())
}

/// `POST /api/missing/confirm`: deletes the records of flagged media.
pub async fn confirm_missing(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    bytes: Bytes,
) -> ApiResult<Json<Value>> {
    let ids = target_ids(&state, &headers, &bytes).await?;
    if ids.is_empty() {
        return Ok(Json(json!({"deleted": 0})));
    }
    let targets = flagged(&state, &ids).await?;
    let deleted = with_session(&state, move |s, ctx| {
        let mut deleted = 0;
        for id in &targets {
            deleted += usize::from(delete_record(ctx, s, *id).map_err(ApiError::internal)?);
        }
        Ok(deleted)
    })
    .await?;
    tracing::info!("Confirmed deletion for {deleted} missing media");
    Ok(Json(json!({"deleted": deleted})))
}

/// `POST /api/missing/reset`: clears the flags of flagged media.
pub async fn reset_missing_flags(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    bytes: Bytes,
) -> ApiResult<Json<Value>> {
    let ids = target_ids(&state, &headers, &bytes).await?;
    if ids.is_empty() {
        return Ok(Json(json!({"cleared": 0})));
    }
    let targets = flagged(&state, &ids).await?;
    let mut tx = state.pool().begin().await?;
    for id in &targets {
        sqlx::query("UPDATE media SET missing_since=NULL, missing_confirmed=0 WHERE media.id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    let cleared = targets.len();
    tracing::info!("Cleared missing flags for {cleared} media");
    Ok(Json(json!({"cleared": cleared})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_sorts_by_count_then_folder() {
        let paths: Vec<String> = ["D:/b/1.jpg", "D:/a/2.jpg", "D:/b/3.jpg", "D:/c/4.jpg"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let s = build_summary(&paths);
        let got: Vec<(String, i64)> = s.into_iter().map(|e| (e.folder, e.count)).collect();
        let sep = if cfg!(windows) { "\\" } else { "/" };
        let want: Vec<(String, i64)> = [("b", 2), ("a", 1), ("c", 1)]
            .iter()
            .map(|(d, n)| (format!("D:{sep}{d}"), *n))
            .collect();
        assert_eq!(got, want);
    }
}
