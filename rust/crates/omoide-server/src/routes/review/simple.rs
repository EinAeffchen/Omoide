//! The review pages that list `media` by one filter and resolve with the
//! shared handler: blurry, no persons, untagged, short videos, low
//! resolution, no EXIF date.

use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{RawQuery, State};
use axum::http::HeaderMap;
use serde_json::{Value, json};
use sqlx::{QueryBuilder, Sqlite};

use super::{
    ACTIONS, Filter, ReviewPage, ReviewRow, push_media_type, resolve_media_action, review_rows,
};
use crate::body::Body;
use crate::error::ApiResult;
use crate::pagination::{KeyKind, SortKey};
use crate::params::{Checks, QueryMap};
use crate::pyjson::utc_dt;
use crate::state::AppState;

/// `cursor` and `limit` (50, 1…200) in their declared positions.
fn cursor_and_limit(q: &QueryMap, checks: &mut Checks) -> (Option<String>, i64) {
    let cursor = q.get("cursor").map(str::to_owned);
    let limit = checks.query_int_in(q, "limit", 50, Some(1), Some(200));
    (cursor, limit.unwrap_or(50))
}

/// The fields every item has, in the schemas' order up to `height`.
fn base_item(m: &ReviewRow) -> serde_json::Map<String, Value> {
    let mut o = serde_json::Map::new();
    o.insert("id".into(), json!(m.id));
    o.insert("filename".into(), json!(m.filename));
    o.insert("path".into(), json!(m.path));
    o.insert("size".into(), json!(m.size.unwrap_or(0)));
    o.insert("thumbnail_path".into(), json!(m.thumbnail_path));
    o
}

fn finish_item(
    mut o: serde_json::Map<String, Value>,
    m: &ReviewRow,
) -> serde_json::Map<String, Value> {
    o.insert("duration".into(), json!(m.duration));
    o.insert("inserted_at".into(), json!(utc_dt(&m.inserted_at)));
    o
}

/// `UntaggedMediaItem`, `NoExifDateItem`, `ShortVideoItem`.
fn plain_item(m: &ReviewRow) -> Value {
    let mut o = base_item(m);
    o.insert("width".into(), json!(m.width));
    o.insert("height".into(), json!(m.height));
    Value::Object(finish_item(o, m))
}

fn page(
    total: i64,
    rows: Vec<ReviewRow>,
    next: Option<String>,
    item: fn(&ReviewRow) -> Value,
) -> Json<ReviewPage> {
    Json(ReviewPage {
        items: rows.iter().map(item).collect(),
        next_cursor: next,
        total,
    })
}

/// The common resolve body fields: `media_ids`, `action`, `select_all`.
struct Resolve {
    media_ids: Vec<i64>,
    action: String,
    select_all: bool,
}

fn resolve_fields(body: &Body, checks: &mut Checks) -> Option<Resolve> {
    let media_ids = body.int_list_or_empty(checks, "media_ids");
    let action = body.literal(checks, "action", &ACTIONS);
    let select_all = body.bool_or(checks, "select_all", false);
    Some(Resolve {
        media_ids: media_ids?,
        action: action?,
        select_all: select_all?,
    })
}

fn opt_media_type(body: &Body, checks: &mut Checks) -> Option<Option<String>> {
    body.opt_str(checks, "media_type")
}

async fn run_resolve(state: &Arc<AppState>, r: Resolve, filter: Filter) -> ApiResult<Json<Value>> {
    let removed = resolve_media_action(
        state,
        r.action,
        &r.media_ids,
        r.select_all,
        &filter,
        "No matching media found.",
    )
    .await?;
    Ok(Json(json!({"removed": removed})))
}

// ---- blur ----

fn blur_filter(threshold: f64, media_type: Option<String>) -> Filter {
    Arc::new(move |q: &mut QueryBuilder<Sqlite>| {
        q.push("media.laplacian_score IS NOT NULL AND media.laplacian_score >= ")
            .push_bind(0)
            .push(" AND media.laplacian_score < ")
            .push_bind(threshold);
        push_media_type(q, media_type.as_deref());
    })
}

/// `GET /api/blur?threshold=100&cursor=&limit=50&media_type=`: blurriest
/// first.
pub async fn get_blurry_media(
    State(state): State<Arc<AppState>>,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<ReviewPage>> {
    let q = QueryMap::parse(query.as_deref());
    let mut checks = Checks::new();
    let threshold = checks.query_float(&q, "threshold");
    if let Some(t) = threshold {
        checks.float_ge(&q, "threshold", t, 0.0, "0");
    }
    let (cursor, limit) = cursor_and_limit(&q, &mut checks);
    let media_type = q.get("media_type").map(str::to_owned);
    checks.finish()?;
    let threshold = threshold.unwrap_or(100.0);
    const KEYS: [SortKey; 2] = [
        SortKey::new("media.laplacian_score", true, KeyKind::Float),
        SortKey::new("media.id", true, KeyKind::Int),
    ];
    let filter = blur_filter(threshold, media_type);
    let (total, rows, next) = review_rows(&state, &filter, &KEYS, cursor.as_deref(), limit).await?;
    Ok(page(total, rows, next, |m| {
        let mut o = base_item(m);
        o.insert("laplacian_score".into(), json!(m.laplacian_score));
        o.insert("width".into(), json!(m.width));
        o.insert("height".into(), json!(m.height));
        Value::Object(finish_item(o, m))
    }))
}

/// `POST /api/blur/resolve` (`BlurResolveRequest`).
pub async fn resolve_blurry(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    bytes: Bytes,
) -> ApiResult<Json<Value>> {
    let mut checks = Checks::new();
    let body = Body::parse(&headers, &bytes, &mut checks)?;
    let r = resolve_fields(&body, &mut checks);
    let threshold = body.float_or(&mut checks, "threshold", 100.0);
    let media_type = opt_media_type(&body, &mut checks);
    checks.finish()?;
    let (Some(r), Some(threshold), Some(media_type)) = (r, threshold, media_type) else {
        return Err(crate::error::ApiError::internal("body not validated"));
    };
    run_resolve(&state, r, blur_filter(threshold, media_type)).await
}

// ---- no persons ----

fn nopersons_filter(media_type: Option<String>, scope: String) -> Filter {
    Arc::new(move |q: &mut QueryBuilder<Sqlite>| {
        if scope == "processed" {
            q.push("media.faces_extracted = 1 AND ");
        }
        q.push("(media.id NOT IN (SELECT face.media_id FROM face))");
        q.push(" AND media.id NOT IN (SELECT personmedialink.media_id FROM personmedialink)");
        push_media_type(q, media_type.as_deref());
    })
}

/// `GET /api/nopersons?cursor=&limit=50&media_type=&scope=processed`.
pub async fn get_no_persons_media(
    State(state): State<Arc<AppState>>,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<ReviewPage>> {
    let q = QueryMap::parse(query.as_deref());
    let mut checks = Checks::new();
    let (cursor, limit) = cursor_and_limit(&q, &mut checks);
    let media_type = q.get("media_type").map(str::to_owned);
    let scope = q.get("scope").unwrap_or("processed").to_owned();
    checks.finish()?;
    const KEYS: [SortKey; 1] = [SortKey::new("media.id", false, KeyKind::Int)];
    let filter = nopersons_filter(media_type, scope);
    let (total, rows, next) = review_rows(&state, &filter, &KEYS, cursor.as_deref(), limit).await?;
    Ok(page(total, rows, next, |m| {
        let mut o = base_item(m);
        o.insert("width".into(), json!(m.width));
        o.insert("height".into(), json!(m.height));
        let mut o = finish_item(o, m);
        o.insert("faces_extracted".into(), json!(m.faces_extracted));
        Value::Object(o)
    }))
}

/// `POST /api/nopersons/resolve` (`NoPersonsResolveRequest`).
pub async fn resolve_no_persons(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    bytes: Bytes,
) -> ApiResult<Json<Value>> {
    let mut checks = Checks::new();
    let body = Body::parse(&headers, &bytes, &mut checks)?;
    let r = resolve_fields(&body, &mut checks);
    let media_type = opt_media_type(&body, &mut checks);
    let scope = body.str_or(&mut checks, "scope", "processed");
    checks.finish()?;
    let (Some(r), Some(media_type), Some(scope)) = (r, media_type, scope) else {
        return Err(crate::error::ApiError::internal("body not validated"));
    };
    run_resolve(&state, r, nopersons_filter(media_type, scope)).await
}

// ---- untagged ----

fn untagged_filter(media_type: Option<String>) -> Filter {
    Arc::new(move |q: &mut QueryBuilder<Sqlite>| {
        q.push("(media.id NOT IN (SELECT mediataglink.media_id FROM mediataglink))");
        push_media_type(q, media_type.as_deref());
    })
}

/// `GET /api/untagged?cursor=&limit=50&media_type=`.
pub async fn get_untagged_media(
    State(state): State<Arc<AppState>>,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<ReviewPage>> {
    let q = QueryMap::parse(query.as_deref());
    let mut checks = Checks::new();
    let (cursor, limit) = cursor_and_limit(&q, &mut checks);
    let media_type = q.get("media_type").map(str::to_owned);
    checks.finish()?;
    const KEYS: [SortKey; 1] = [SortKey::new("media.id", false, KeyKind::Int)];
    let filter = untagged_filter(media_type);
    let (total, rows, next) = review_rows(&state, &filter, &KEYS, cursor.as_deref(), limit).await?;
    Ok(page(total, rows, next, plain_item))
}

/// `POST /api/untagged/resolve` (`UntaggedResolveRequest`).
pub async fn resolve_untagged(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    bytes: Bytes,
) -> ApiResult<Json<Value>> {
    let mut checks = Checks::new();
    let body = Body::parse(&headers, &bytes, &mut checks)?;
    let r = resolve_fields(&body, &mut checks);
    let media_type = opt_media_type(&body, &mut checks);
    checks.finish()?;
    let (Some(r), Some(media_type)) = (r, media_type) else {
        return Err(crate::error::ApiError::internal("body not validated"));
    };
    run_resolve(&state, r, untagged_filter(media_type)).await
}

// ---- short videos ----

fn short_filter(max_duration: f64) -> Filter {
    Arc::new(move |q: &mut QueryBuilder<Sqlite>| {
        q.push("media.duration IS NOT NULL AND media.duration >= ")
            .push_bind(0)
            .push(" AND media.duration < ")
            .push_bind(max_duration);
    })
}

/// `GET /api/shortvideos?max_duration=10&cursor=&limit=50`: shortest
/// first.
pub async fn get_short_videos(
    State(state): State<Arc<AppState>>,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<ReviewPage>> {
    let q = QueryMap::parse(query.as_deref());
    let mut checks = Checks::new();
    let max_duration = checks.query_float(&q, "max_duration");
    if let Some(d) = max_duration {
        checks.float_ge(&q, "max_duration", d, 0.0, "0");
    }
    let (cursor, limit) = cursor_and_limit(&q, &mut checks);
    checks.finish()?;
    const KEYS: [SortKey; 2] = [
        SortKey::new("media.duration", true, KeyKind::Float),
        SortKey::new("media.id", true, KeyKind::Int),
    ];
    let filter = short_filter(max_duration.unwrap_or(10.0));
    let (total, rows, next) = review_rows(&state, &filter, &KEYS, cursor.as_deref(), limit).await?;
    Ok(page(total, rows, next, plain_item))
}

/// `POST /api/shortvideos/resolve` (`ShortVideoResolveRequest`).
pub async fn resolve_short_videos(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    bytes: Bytes,
) -> ApiResult<Json<Value>> {
    let mut checks = Checks::new();
    let body = Body::parse(&headers, &bytes, &mut checks)?;
    let r = resolve_fields(&body, &mut checks);
    let max_duration = body.float_or(&mut checks, "max_duration", 10.0);
    checks.finish()?;
    let (Some(r), Some(max_duration)) = (r, max_duration) else {
        return Err(crate::error::ApiError::internal("body not validated"));
    };
    run_resolve(&state, r, short_filter(max_duration)).await
}

// ---- low resolution ----

fn lowres_filter(max_pixels: i64, media_type: Option<String>) -> Filter {
    Arc::new(move |q: &mut QueryBuilder<Sqlite>| {
        q.push("media.width IS NOT NULL AND media.height IS NOT NULL AND media.width * media.height < ")
            .push_bind(max_pixels);
        push_media_type(q, media_type.as_deref());
    })
}

/// `GET /api/lowresolution?max_pixels=1000000&cursor=&limit=50&media_type=`:
/// fewest pixels first.
pub async fn get_low_res_media(
    State(state): State<Arc<AppState>>,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<ReviewPage>> {
    let q = QueryMap::parse(query.as_deref());
    let mut checks = Checks::new();
    let max_pixels = checks.query_int_in(&q, "max_pixels", 1_000_000, Some(1), None);
    let (cursor, limit) = cursor_and_limit(&q, &mut checks);
    let media_type = q.get("media_type").map(str::to_owned);
    checks.finish()?;
    const KEYS: [SortKey; 2] = [
        SortKey::new("media.width * media.height", true, KeyKind::Int),
        SortKey::new("media.id", true, KeyKind::Int),
    ];
    let filter = lowres_filter(max_pixels.unwrap_or(1_000_000), media_type);
    let (total, rows, next) = review_rows(&state, &filter, &KEYS, cursor.as_deref(), limit).await?;
    Ok(page(total, rows, next, |m| {
        let mut o = base_item(m);
        o.insert("width".into(), json!(m.width));
        o.insert("height".into(), json!(m.height));
        o.insert(
            "pixel_count".into(),
            json!(m.width.unwrap_or(0) * m.height.unwrap_or(0)),
        );
        Value::Object(finish_item(o, m))
    }))
}

/// `POST /api/lowresolution/resolve` (`LowResResolveRequest`).
pub async fn resolve_low_res(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    bytes: Bytes,
) -> ApiResult<Json<Value>> {
    let mut checks = Checks::new();
    let body = Body::parse(&headers, &bytes, &mut checks)?;
    let r = resolve_fields(&body, &mut checks);
    let max_pixels = body.int_or(&mut checks, "max_pixels", 1_000_000);
    let media_type = opt_media_type(&body, &mut checks);
    checks.finish()?;
    let (Some(r), Some(max_pixels), Some(media_type)) = (r, max_pixels, media_type) else {
        return Err(crate::error::ApiError::internal("body not validated"));
    };
    run_resolve(&state, r, lowres_filter(max_pixels, media_type)).await
}

// ---- no EXIF date ----

fn noexif_filter(media_type: Option<String>) -> Filter {
    Arc::new(move |q: &mut QueryBuilder<Sqlite>| {
        q.push(
            "(media.id NOT IN (SELECT exifdata.media_id FROM exifdata \
             WHERE exifdata.timestamp IS NOT NULL))",
        );
        push_media_type(q, media_type.as_deref());
    })
}

/// `GET /api/noexifdate?cursor=&limit=50&media_type=`.
pub async fn get_no_exif_date_media(
    State(state): State<Arc<AppState>>,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<ReviewPage>> {
    let q = QueryMap::parse(query.as_deref());
    let mut checks = Checks::new();
    let (cursor, limit) = cursor_and_limit(&q, &mut checks);
    let media_type = q.get("media_type").map(str::to_owned);
    checks.finish()?;
    const KEYS: [SortKey; 1] = [SortKey::new("media.id", false, KeyKind::Int)];
    let filter = noexif_filter(media_type);
    let (total, rows, next) = review_rows(&state, &filter, &KEYS, cursor.as_deref(), limit).await?;
    Ok(page(total, rows, next, plain_item))
}

/// `POST /api/noexifdate/resolve` (`NoExifDateResolveRequest`).
pub async fn resolve_no_exif_date(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    bytes: Bytes,
) -> ApiResult<Json<Value>> {
    let mut checks = Checks::new();
    let body = Body::parse(&headers, &bytes, &mut checks)?;
    let r = resolve_fields(&body, &mut checks);
    let media_type = opt_media_type(&body, &mut checks);
    checks.finish()?;
    let (Some(r), Some(media_type)) = (r, media_type) else {
        return Err(crate::error::ApiError::internal("body not validated"));
    };
    run_resolve(&state, r, noexif_filter(media_type)).await
}
