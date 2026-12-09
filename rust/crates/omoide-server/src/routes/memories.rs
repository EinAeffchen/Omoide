//! `app/api/memories.py`: "on this day" groups, the highlights of a year
//! and the years that have media.

use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock};

use axum::Json;
use axum::extract::{RawQuery, State};
use chrono::Datelike;
use regex::Regex;
use serde::Serialize;
use serde_json::{Map, Value};

use crate::error::{ApiResult, ValidationItem};
use crate::models::{MediaPreview, MediaPreviewRow, PREVIEW_COLUMNS};
use crate::params::{Checks, QueryMap};
use crate::state::AppState;

/// `_BROWSABLE`: shown in the gallery.
const BROWSABLE: &str = "media.processing_error IS NULL AND media.missing_since IS NULL \
     AND media.thumbnail_path IS NOT NULL";

const DATE_PATTERN: &str = r"^\d{2}-\d{2}$";
static DATE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(DATE_PATTERN).expect("pattern"));

#[derive(Debug, Serialize)]
pub struct MemoryGroup {
    year: i64,
    items: Vec<MediaPreview>,
}

/// `GET /api/memories?date=MM-DD&per_year=12`: media taken on this day
/// (local date by default) in earlier years, newest year first, at most
/// `per_year` (1…50) each.
pub async fn get_memories(
    State(state): State<Arc<AppState>>,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<Vec<MemoryGroup>>> {
    let q = QueryMap::parse(query.as_deref());
    let mut checks = Checks::new();
    let date = q.get("date").map(str::to_owned);
    if let Some(raw) = &date
        && !DATE_RE.is_match(raw)
    {
        let mut ctx = Map::new();
        ctx.insert("pattern".into(), Value::from(DATE_PATTERN));
        checks.push(
            ValidationItem::new(
                "string_pattern_mismatch",
                crate::loc!["query", "date"],
                format!("String should match pattern '{DATE_PATTERN}'"),
                Value::from(raw.as_str()),
            )
            .with_ctx(ctx),
        );
    }
    let per_year = checks.query_int_in(&q, "per_year", 12, Some(1), Some(50));
    checks.finish()?;
    let per_year = per_year.unwrap_or(12) as usize;
    let now = chrono::Local::now();
    let month_day = date.unwrap_or_else(|| now.format("%m-%d").to_string());

    let mut c = state.pool().acquire().await?;
    let rows: Vec<MediaPreviewRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {PREVIEW_COLUMNS} FROM media WHERE {BROWSABLE} \
         AND strftime('%m-%d', media.created_at) = ? AND strftime('%Y', media.created_at) < ? \
         ORDER BY media.created_at DESC, media.id DESC"
    )))
    .bind(&month_day)
    .bind(now.year().to_string())
    .fetch_all(&mut *c)
    .await?;
    let mut groups: BTreeMap<i64, Vec<MediaPreview>> = BTreeMap::new();
    for row in rows {
        let Some(year) = row.created_at.get(..4).and_then(|y| y.parse().ok()) else {
            continue;
        };
        let bucket = groups.entry(year).or_default();
        if bucket.len() < per_year {
            bucket.push(row.into());
        }
    }
    Ok(Json(
        groups
            .into_iter()
            .rev()
            .map(|(year, items)| MemoryGroup { year, items })
            .collect(),
    ))
}

/// `GET /api/memories/highlights?year=&limit=60`: a year's best media by
/// favorite (4), faces (up to 3), sharpness (1) and views (up to 2).
pub async fn get_highlights(
    State(state): State<Arc<AppState>>,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<Vec<MediaPreview>>> {
    let q = QueryMap::parse(query.as_deref());
    let mut checks = Checks::new();
    let year = if q.get("year").is_some() {
        checks.query_int_in(&q, "year", 0, Some(1900), Some(2200))
    } else {
        checks.push(ValidationItem::missing(crate::loc!["query", "year"]));
        None
    };
    let limit = checks.query_int_in(&q, "limit", 60, Some(1), Some(200));
    checks.finish()?;
    let (Some(year), Some(limit)) = (year, limit) else {
        return Err(crate::error::ApiError::internal("query not validated"));
    };
    let mut c = state.pool().acquire().await?;
    let rows: Vec<MediaPreviewRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {PREVIEW_COLUMNS} FROM media WHERE {BROWSABLE} \
         AND media.created_at >= ? AND media.created_at < ? \
         ORDER BY CASE WHEN (media.is_favorite IS 1) THEN 4 ELSE 0 END \
         + min((SELECT count(face.id) FROM face WHERE face.media_id = media.id), 3) \
         + CASE WHEN (media.laplacian_score > 100) THEN 1 ELSE 0 END \
         + min(coalesce(media.views, 0), 5) * 0.4 DESC, \
         media.created_at DESC, media.id DESC LIMIT ?"
    )))
    .bind(format!("{year:04}-01-01 00:00:00.000000"))
    .bind(format!("{:04}-01-01 00:00:00.000000", year + 1))
    .bind(limit)
    .fetch_all(&mut *c)
    .await?;
    Ok(Json(rows.into_iter().map(MediaPreview::from).collect()))
}

#[derive(Debug, Serialize)]
pub struct HighlightYear {
    year: i64,
    count: i64,
}

/// `GET /api/memories/highlights/years`: years with browsable media,
/// newest first.
pub async fn get_highlight_years(
    State(state): State<Arc<AppState>>,
) -> ApiResult<Json<Vec<HighlightYear>>> {
    let mut c = state.pool().acquire().await?;
    let rows: Vec<(Option<String>, i64)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT strftime('%Y', media.created_at) AS year, count(media.id) FROM media \
         WHERE {BROWSABLE} GROUP BY year ORDER BY strftime('%Y', media.created_at) DESC"
    )))
    .fetch_all(&mut *c)
    .await?;
    Ok(Json(
        rows.into_iter()
            .filter_map(|(year, count)| {
                Some(HighlightYear {
                    year: year?.parse().ok()?,
                    count,
                })
            })
            .collect(),
    ))
}
