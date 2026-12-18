//! `app/api/search.py`: `/api/search` (CLIP text and image search, person
//! and tag name search). SQL as SQLAlchemy emits it (captured on a profile
//! copy, P4-4).

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{RawQuery, State, rejection::BytesRejection};
use axum::http::{HeaderMap, StatusCode};
use omoide_db::vectors::vector_to_blob;
use omoide_media::decode::{open_bytes, pillow_convert_rgb};
use omoide_media::pyfmt::py_repr_f64;
use omoide_ml::clip::get_index_encoder;
use omoide_ml::clip::text::py_is_space;
use serde::Serialize;
use sqlx::{AssertSqlSafe, QueryBuilder, Sqlite, SqliteConnection};

use super::media::listing::MediaFilters;
use crate::error::{ApiError, ApiResult};
use crate::models::{
    CursorPage, MediaPreview, MediaPreviewRow, PERSON_COLUMNS, PREVIEW_COLUMNS, PersonRead,
    PersonRow, SceneSearchResult, TagSearchHit, TagSimple, person_reads, tag_search_reads,
};
use crate::multipart::Form;
use crate::pagination::{KeyKind, Page, SortKey, paginate, paginate_with_lookahead};
use crate::params::{Checks, QueryMap, py_float};
use crate::state::AppState;

/// `_MAX_KNN_RESULTS`: how many ANN results the global KNN path fetches
/// (so how many pages are reachable).
const MAX_KNN_RESULTS: i64 = 300;
const MAX_SEARCH_PAGE_SIZE: i64 = 200;
const MAX_IMAGE_BYTES: usize = 64 * 1024 * 1024;
pub(crate) const MAX_IMAGE_REQUEST_BYTES: usize = MAX_IMAGE_BYTES + 64 * 1024;
const FILENAME_CURSOR_PREFIX: &str = "filename:";

/// `CombinedMediaSearchResult`.
#[derive(Debug, Default, Serialize)]
pub struct CombinedMediaSearchResult {
    persons: Vec<PersonRead>,
    media: Vec<MediaPreview>,
    next_cursor: Option<String>,
}

/// How many rows `rows[:limit]` keeps (Python slicing: a negative limit
/// counts from the end).
pub(crate) fn py_head(len: usize, limit: i64) -> usize {
    if limit >= 0 {
        usize::try_from(limit).map_or(len, |l| l.min(len))
    } else {
        len.saturating_sub(usize::try_from(limit.unsigned_abs()).unwrap_or(usize::MAX))
    }
}

/// `len(rows) > limit`.
pub(crate) fn more_than(len: usize, limit: i64) -> bool {
    i64::try_from(len).unwrap_or(i64::MAX) > limit
}

/// Python's `int(text)`: whitespace stripped, optional sign, `_` only
/// between digits.
fn python_int(text: &str) -> Option<i64> {
    let s = text.trim();
    let digits = s.strip_prefix(['+', '-']).unwrap_or(s);
    let b = digits.as_bytes();
    let ok = !b.is_empty()
        && b.first().is_some_and(u8::is_ascii_digit)
        && b.last().is_some_and(u8::is_ascii_digit)
        && b.iter().all(|c| c.is_ascii_digit() || *c == b'_')
        && !digits.contains("__");
    if !ok {
        return None;
    }
    s.replace('_', "").parse().ok()
}

/// The `"<distance>_<id>"` relevance cursor.
fn parse_distance_cursor(cursor: &str) -> ApiResult<(f64, i64)> {
    let invalid = || ApiError::bad_request("Invalid cursor format");
    let (dist, id) = cursor.rsplit_once('_').ok_or_else(invalid)?;
    Ok((
        py_float(dist).ok_or_else(invalid)?,
        python_int(id).ok_or_else(invalid)?,
    ))
}

pub(super) async fn active_index(
    state: &AppState,
    c: &mut SqliteConnection,
) -> ApiResult<(omoide_db::clip_index::Index, String)> {
    omoide_db::clip_index::active(c, state.settings().ai.clip_model)
        .await?
        .ok_or_else(|| {
            ApiError::new(
                axum::http::StatusCode::CONFLICT,
                omoide_db::clip_index::NO_ACTIVE_INDEX,
            )
        })
}

fn index_cursor(cursor: Option<String>, generation: &str) -> ApiResult<Option<String>> {
    if generation.is_empty() {
        return Ok(cursor);
    }
    let prefix = format!("{generation}:");
    cursor
        .filter(|v| !v.is_empty())
        .map(|value| {
            value
                .strip_prefix(&prefix)
                .map(str::to_owned)
                .ok_or_else(|| {
                    ApiError::new(
                        axum::http::StatusCode::CONFLICT,
                        "The CLIP index changed. Restart this search from the first page.",
                    )
                })
        })
        .transpose()
}

fn scope_cursor(cursor: Option<String>, generation: &str) -> Option<String> {
    if generation.is_empty() {
        return cursor;
    }
    cursor.map(|cursor| format!("{generation}:{cursor}"))
}

/// `encode_text_query` as the stored vector bytes.
async fn encode_text(
    state: &AppState,
    index: omoide_db::clip_index::Index,
    text: String,
) -> ApiResult<Vec<u8>> {
    let settings = state.settings();
    tokio::task::spawn_blocking(move || {
        let clip = get_index_encoder(
            index.model,
            &settings.general.models_dir(),
            settings.processors.prefer_gpu,
            index.id() != 0,
        )
        .map_err(ApiError::internal)?;
        let features = clip
            .encode_texts(&[text.as_str()])
            .map_err(ApiError::internal)?;
        Ok(vector_to_blob(&features.row(0).to_vec()))
    })
    .await
    .map_err(ApiError::internal)?
}

/// `encode_uploaded_image`: `Image.open(...).convert("RGB")` (no
/// orientation, no draft), then the CLIP image encoder.
async fn encode_image(
    state: &AppState,
    index: omoide_db::clip_index::Index,
    data: Vec<u8>,
) -> ApiResult<Vec<u8>> {
    let settings = state.settings();
    tokio::task::spawn_blocking(move || {
        let image = open_bytes(Path::new("<upload>"), data)
            .and_then(|opened| opened.decode())
            .map_err(|e| {
                tracing::error!("Failed to open uploaded image: {}", e.py_str());
                ApiError::bad_request("Invalid or corrupt image file.")
            })?;
        let rgb = pillow_convert_rgb(&image);
        let clip = get_index_encoder(
            index.model,
            &settings.general.models_dir(),
            settings.processors.prefer_gpu,
            index.id() != 0,
        )
        .map_err(ApiError::internal)?;
        let features = clip.encode_images(&[rgb]).map_err(ApiError::internal)?;
        Ok(vector_to_blob(&features.row(0).to_vec()))
    })
    .await
    .map_err(ApiError::internal)?
}

/// `select(Media).where(Media.id.in_(ids))` as previews, in `ids` order
/// (ids without a row are skipped).
async fn previews_in_order(c: &mut SqliteConnection, ids: &[i64]) -> ApiResult<Vec<MediaPreview>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut q = QueryBuilder::<Sqlite>::new(format!(
        "SELECT {PREVIEW_COLUMNS} FROM media WHERE media.id IN ("
    ));
    let mut list = q.separated(", ");
    for id in ids {
        list.push_bind(*id);
    }
    q.push(")");
    let rows: Vec<MediaPreviewRow> = q.build_query_as().fetch_all(&mut *c).await?;
    let by_id: HashMap<i64, MediaPreviewRow> = rows.into_iter().map(|r| (r.id, r)).collect();
    // a repeated id repeats, like `[id_map[mid] for mid in media_ids …]`
    Ok(ids
        .iter()
        .filter_map(|id| by_id.get(id).cloned())
        .map(MediaPreview::from)
        .collect())
}

/// `_person_media_filter_sql`: media of one person (faces or manual links),
/// or the media where every person's face was detected together.
fn person_media_filter_sql(person_ids: &[i64]) -> String {
    if let [pid] = person_ids {
        return format!(
            "(SELECT media_id FROM face WHERE person_id = {pid} \
             UNION SELECT media_id FROM personmedialink WHERE person_id = {pid})"
        );
    }
    person_ids
        .iter()
        .map(|pid| format!("SELECT media_id FROM face WHERE person_id = {pid}"))
        .collect::<Vec<_>>()
        .join("\n            INTERSECT\n            ")
}

/// `_find_by_filename`: media whose filename, or filename without its last
/// extension, equals the query (case-insensitive).
async fn find_by_filename(
    c: &mut SqliteConnection,
    query: &str,
    order: &str,
    limit: i64,
    cursor: Option<&str>,
    filters: &MediaFilters,
) -> ApiResult<(Vec<MediaPreview>, Option<String>)> {
    if query.is_empty() {
        return Ok((Vec::new(), None));
    }
    let lower = query.to_lowercase();
    let escaped = lower
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    const KEY: SortKey = SortKey::new("media.id", true, KeyKind::Int);
    const DATE_KEYS: [SortKey; 2] = [
        SortKey::new("media.inserted_at", false, KeyKind::DateTime),
        SortKey::new("media.id", false, KeyKind::Int),
    ];
    let keys = if order == "date" {
        &DATE_KEYS[..]
    } else {
        std::slice::from_ref(&KEY)
    };
    let mut tag = format!("{order}:{lower}");
    if *filters != MediaFilters::default() {
        tag.push_str(&serde_json::to_string(filters).expect("serializable filters"));
    }
    let (rows, next) = paginate_with_lookahead::<MediaPreviewRow>(
        c,
        PREVIEW_COLUMNS,
        "FROM media WHERE ",
        |q| {
            q.push("(lower(media.filename) = ")
                .push_bind(lower.clone())
                .push(" OR (lower(media.filename) LIKE ")
                .push_bind(format!("{escaped}.%"))
                .push(" ESCAPE '\\' AND instr(substr(media.filename, length(")
                .push_bind(lower)
                .push(") + 2), '.') = 0))");
            filters.bind(q);
        },
        Page {
            keys,
            cursor,
            limit,
            tag: &tag,
        },
    )
    .await?;
    Ok((
        rows.into_iter().map(MediaPreview::from).collect(),
        next.map(|cursor| format!("{FILENAME_CURSOR_PREFIX}{cursor}")),
    ))
}

/// `PersonRead`s of the ids, in their order.
async fn persons_in_order(c: &mut SqliteConnection, ids: &[i64]) -> ApiResult<Vec<PersonRead>> {
    let mut q = QueryBuilder::<Sqlite>::new(format!(
        "SELECT {PERSON_COLUMNS} FROM person WHERE person.id IN ("
    ));
    let mut list = q.separated(", ");
    for id in ids {
        list.push_bind(*id);
    }
    q.push(")");
    let rows: Vec<PersonRow> = q.build_query_as().fetch_all(&mut *c).await?;
    let mut by_id: HashMap<i64, PersonRead> = person_reads(c, &rows)
        .await?
        .into_iter()
        .map(|p| (p.id, p))
        .collect();
    Ok(ids.iter().filter_map(|id| by_id.remove(id)).collect())
}

/// The common query parameters (`query`, `limit`, `cursor`).
struct TextQuery {
    query: String,
    limit: i64,
    cursor: Option<String>,
}

/// Reads `query: str = ""`, `limit: int = 20`, `cursor: str | None`; the
/// 422s come in `order`'s declaration order (only `limit` can fail).
fn text_query(q: &QueryMap, checks: &mut Checks) -> TextQuery {
    TextQuery {
        query: q.get("query").unwrap_or("").to_string(),
        limit: search_limit(q, checks),
        cursor: q.get("cursor").map(str::to_string),
    }
}

fn search_limit(q: &QueryMap, checks: &mut Checks) -> i64 {
    checks
        .query_int_in(q, "limit", 20, Some(1), Some(MAX_SEARCH_PAGE_SIZE))
        .unwrap_or(20)
}

fn image_too_large() -> ApiError {
    ApiError::new(
        StatusCode::PAYLOAD_TOO_LARGE,
        "Choose an image of 64 MiB or smaller.",
    )
}

#[derive(sqlx::FromRow)]
struct RankedHit {
    hit_id: i64,
    media_id: i64,
    score: f64,
}

/// Search eligible vectors before applying the result limit. Filtering the
/// global top 300 would discard less common cameras and later pages.
struct FilteredSearch<'a> {
    filters: &'a MediaFilters,
    people: &'a [i64],
    text: &'a str,
    index: omoide_db::clip_index::Index,
    max_distance: f64,
}
impl FilteredSearch<'_> {
    async fn page(
        &self,
        c: &mut SqliteConnection,
        embedding: Vec<u8>,
        scenes: bool,
        order: &str,
        limit: i64,
        cursor: Option<&str>,
    ) -> ApiResult<(Vec<RankedHit>, Option<String>)> {
        let (table, id) = if scenes {
            (self.index.scenes(), "scene_id")
        } else {
            (self.index.media(), "media_id")
        };
        let keys = if order == "date" {
            [
                SortKey::new("media.inserted_at", false, KeyKind::DateTime),
                SortKey::new("ranked.hit_id", false, KeyKind::Int),
            ]
        } else {
            [
                SortKey::new("ranked.score", true, KeyKind::Float),
                SortKey::new("ranked.hit_id", true, KeyKind::Int),
            ]
        };
        let tag = serde_json::to_string(&(scenes, order, self.text, self.people, self.filters))
            .expect("serializable search");
        let from =
            format!("FROM (SELECT v.{id} AS hit_id, v.media_id, vec_distance_L2(v.embedding, ");
        paginate_with_lookahead(
            c,
            "ranked.hit_id, ranked.media_id, ranked.score",
            &from,
            |b| {
                b.push_bind(embedding).push(format!(
                    ") AS score FROM {table} v WHERE v.media_id IN \
                     (SELECT media.id FROM media WHERE 1"
                ));
                if !self.people.is_empty() {
                    b.push(" AND media.id IN (")
                        .push(person_media_filter_sql(self.people))
                        .push(")");
                }
                self.filters.bind(b);
                b.push(")) ranked JOIN media ON media.id=ranked.media_id WHERE ranked.score < ")
                    .push_bind(self.max_distance);
            },
            Page {
                keys: &keys,
                cursor,
                limit,
                tag: &tag,
            },
        )
        .await
    }
}

/// `POST /api/search/by-image` (read-only in presentation mode).
pub async fn search_by_image(
    State(state): State<Arc<AppState>>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    bytes: Result<Bytes, BytesRejection>,
) -> ApiResult<Json<Vec<MediaPreview>>> {
    let bytes = bytes.map_err(|error| {
        if error.status() == StatusCode::PAYLOAD_TOO_LARGE {
            image_too_large()
        } else {
            ApiError::new(error.status(), "Could not read the uploaded image.")
        }
    })?;
    let form = Form::parse(&headers, &bytes)?;
    let q = QueryMap::parse(query.as_deref());
    let mut checks = Checks::new();
    let limit = search_limit(&q, &mut checks);
    let data = form.file("file", &mut checks).unwrap_or_default();
    checks.finish()?;
    if data.len() > MAX_IMAGE_BYTES {
        return Err(image_too_large());
    }
    let data = data.to_vec();
    let _profile = state.profile_gate.read().await;
    let mut c = state.pool().begin().await?;
    let (index, _) = active_index(&state, &mut c).await?;
    let media_table = index.media();
    let vec_blob = encode_image(&state, index, data).await?;
    let max_dist = 2.0 - state.settings().ai.min_similarity_dist;
    let rows: Vec<(i64, f64)> = sqlx::query_as(AssertSqlSafe(format!(
        "SELECT media_id, distance FROM {media_table} \
         WHERE embedding MATCH ? AND k = ? AND distance < ? ORDER BY distance"
    )))
    .bind(&vec_blob)
    .bind(limit)
    .bind(max_dist)
    .fetch_all(&mut *c)
    .await?;
    let ids: Vec<i64> = rows.iter().map(|r| r.0).collect();
    Ok(Json(previews_in_order(&mut c, &ids).await?))
}

/// `GET /api/search/combined`: free text (CLIP) search; named persons are
/// matched out of the query and restrict the media to theirs.
pub async fn search_combined(
    State(state): State<Arc<AppState>>,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<CombinedMediaSearchResult>> {
    let q = QueryMap::parse(query.as_deref());
    let mut checks = Checks::new();
    let TextQuery {
        query,
        limit,
        cursor,
    } = text_query(&q, &mut checks);
    let order_by = q.get("order_by").unwrap_or("relevance").to_string();
    checks.finish()?;
    let filters = MediaFilters::parse(&q)?;
    if order_by != "relevance" && order_by != "date" {
        return Err(ApiError::bad_request(
            "order_by must be 'relevance' or 'date'",
        ));
    }
    if query.is_empty() {
        return Ok(Json(CombinedMediaSearchResult::default()));
    }
    let _profile = state.profile_gate.read().await;
    let mut c = state.pool().begin().await?;

    // an exact filename match takes priority over vector search
    let filename_cursor = cursor
        .as_deref()
        .and_then(|c| c.strip_prefix(FILENAME_CURSOR_PREFIX));
    if cursor.as_deref().is_none_or(str::is_empty) || filename_cursor.is_some() {
        // A filter can narrow an exact filename match to zero. Keep the result
        // empty in that case, without falling through to an unrelated CLIP search.
        let probe = filename_cursor.is_none() && filters != MediaFilters::default();
        let unfiltered = MediaFilters::default();
        let (mut media, mut next_cursor) = find_by_filename(
            &mut c,
            query.trim(),
            &order_by,
            if probe { 1 } else { limit },
            filename_cursor,
            if probe { &unfiltered } else { &filters },
        )
        .await?;
        if !media.is_empty() || filename_cursor.is_some() {
            if probe {
                (media, next_cursor) =
                    find_by_filename(&mut c, query.trim(), &order_by, limit, None, &filters)
                        .await?;
            }
            return Ok(Json(CombinedMediaSearchResult {
                media,
                next_cursor,
                ..Default::default()
            }));
        }
    }

    let names = state.person_names.get(&mut c).await?;
    let (person_ids, search_text) = names.match_persons(&query);
    tracing::debug!("PERSON IDS: {person_ids:?}");

    // the persons only on the first page
    let persons = if !person_ids.is_empty() && cursor.is_none() {
        persons_in_order(&mut c, &person_ids).await?
    } else {
        Vec::new()
    };

    tracing::debug!("SEARCH TEXT: {search_text}");
    if search_text.is_empty() && !person_ids.is_empty() {
        // no text left: the persons' most recent media, no vector search
        let ids_str = person_ids
            .iter()
            .map(i64::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let tag = serde_json::to_string(&(&person_ids, &filters)).expect("serializable filters");
        let from = format!(
            "FROM media WHERE media.id IN (\
             SELECT media_id FROM face WHERE person_id IN ({ids_str}) UNION \
             SELECT media_id FROM personmedialink WHERE person_id IN ({ids_str}))"
        );
        let (rows, next_cursor) = paginate_with_lookahead::<MediaPreviewRow>(
            &mut c,
            PREVIEW_COLUMNS,
            &from,
            |b| filters.bind(b),
            Page {
                keys: &[
                    SortKey::new("media.inserted_at", false, KeyKind::DateTime),
                    SortKey::new("media.id", false, KeyKind::Int),
                ],
                cursor: cursor.as_deref(),
                limit,
                tag: &tag,
            },
        )
        .await?;
        return Ok(Json(CombinedMediaSearchResult {
            persons,
            media: rows.into_iter().map(MediaPreview::from).collect(),
            next_cursor,
        }));
    }
    if search_text.is_empty() {
        return Ok(Json(CombinedMediaSearchResult {
            persons,
            ..Default::default()
        }));
    }
    let (index, generation) = active_index(&state, &mut c).await?;
    let max_dist = state.settings().ai.search_max_distance(index.model);
    let media_table = index.media();
    let cursor = index_cursor(cursor, &generation)?;
    let vec_blob = encode_text(&state, index, search_text).await?;

    if filters != MediaFilters::default() {
        let search = FilteredSearch {
            filters: &filters,
            people: &person_ids,
            text: &query,
            index,
            max_distance: max_dist,
        };
        let (rows, next_cursor) = search
            .page(&mut c, vec_blob, false, &order_by, limit, cursor.as_deref())
            .await?;
        let ids = rows.iter().map(|r| r.media_id).collect::<Vec<_>>();
        return Ok(Json(CombinedMediaSearchResult {
            persons,
            media: previews_in_order(&mut c, &ids).await?,
            next_cursor: scope_cursor(next_cursor, &generation),
        }));
    }
    if order_by == "relevance" {
        // paginated by the (distance, media_id) composite cursor
        let (min_dist, cursor_id) = match cursor.as_deref().filter(|c| !c.is_empty()) {
            Some(cursor) => parse_distance_cursor(cursor)?,
            None => (0.0, 0),
        };
        let rows: Vec<(i64, f64)> = if !person_ids.is_empty() {
            // Match vec0's L2 metric, including the relevance cursor.
            let media_filter = person_media_filter_sql(&person_ids);
            tracing::debug!("{media_filter}");
            sqlx::query_as(AssertSqlSafe(format!(
                "SELECT media_id, distance FROM ( SELECT me.media_id, \
                 vec_distance_L2(me.embedding, ?) AS distance FROM {media_table} me \
                 WHERE me.media_id IN ( {media_filter} ) ) ranked \
                 WHERE distance < ? AND (distance > ? OR (distance = ? AND media_id > ?)) \
                 ORDER BY distance, media_id LIMIT ?"
            )))
            .bind(&vec_blob)
            .bind(max_dist)
            .bind(min_dist)
            .bind(min_dist)
            .bind(cursor_id)
            .bind(limit.saturating_add(1))
            .fetch_all(&mut *c)
            .await?
        } else {
            // the global KNN index; the media_id tiebreak applied here
            let rows: Vec<(i64, f64)> = sqlx::query_as(AssertSqlSafe(format!(
                "SELECT media_id, distance FROM {media_table} \
                 WHERE embedding MATCH ? AND k = ? AND distance < ? AND distance > ? \
                 ORDER BY distance"
            )))
            .bind(&vec_blob)
            .bind(MAX_KNN_RESULTS)
            .bind(max_dist)
            .bind(min_dist)
            .fetch_all(&mut *c)
            .await?;
            if cursor_id != 0 {
                rows.into_iter()
                    .filter(|r| {
                        r.1 > min_dist || ((r.1 - min_dist).abs() < 1e-9 && r.0 > cursor_id)
                    })
                    .collect()
            } else {
                rows
            }
        };
        let page = &rows[..py_head(rows.len(), limit)];
        let has_more = more_than(rows.len(), limit);
        let ids: Vec<i64> = page.iter().map(|r| r.0).collect();
        let media = previews_in_order(&mut c, &ids).await?;
        let next_cursor = match page.last() {
            Some((id, dist)) if has_more => Some(format!("{}_{id}", py_repr_f64(*dist))),
            _ => None,
        };
        return Ok(Json(CombinedMediaSearchResult {
            persons,
            media,
            next_cursor: scope_cursor(next_cursor, &generation),
        }));
    }

    // date order: every vector candidate (up to MAX_KNN_RESULTS), then
    // paginated by (inserted_at DESC, id DESC)
    let candidates: Vec<i64> = if !person_ids.is_empty() {
        let media_filter = person_media_filter_sql(&person_ids);
        sqlx::query_scalar(AssertSqlSafe(format!(
            "SELECT me.media_id FROM {media_table} me \
             WHERE me.media_id IN ( {media_filter} ) \
             AND vec_distance_L2(me.embedding, ?) < ?"
        )))
        .bind(&vec_blob)
        .bind(max_dist)
        .fetch_all(&mut *c)
        .await?
    } else {
        sqlx::query_scalar(AssertSqlSafe(format!(
            "SELECT media_id FROM {media_table} \
             WHERE embedding MATCH ? AND k = ? AND distance < ? ORDER BY distance"
        )))
        .bind(&vec_blob)
        .bind(MAX_KNN_RESULTS)
        .bind(max_dist)
        .fetch_all(&mut *c)
        .await?
    };
    if candidates.is_empty() {
        return Ok(Json(CombinedMediaSearchResult {
            persons,
            ..Default::default()
        }));
    }
    const DATE_KEYS: [SortKey; 2] = [
        SortKey::new("media.inserted_at", false, KeyKind::DateTime),
        SortKey::new("media.id", false, KeyKind::Int),
    ];
    let (rows, next_cursor) = paginate::<MediaPreviewRow>(
        &mut c,
        PREVIEW_COLUMNS,
        "FROM media WHERE media.id IN (",
        |q| {
            let mut list = q.separated(", ");
            for id in &candidates {
                list.push_bind(*id);
            }
            q.push(")");
        },
        Page {
            keys: &DATE_KEYS,
            cursor: cursor.as_deref(),
            limit,
            tag: "date",
        },
    )
    .await?;
    Ok(Json(CombinedMediaSearchResult {
        persons,
        media: rows.into_iter().map(MediaPreview::from).collect(),
        next_cursor: scope_cursor(next_cursor, &generation),
    }))
}

#[derive(sqlx::FromRow)]
struct SceneHit {
    scene_id: i64,
    scene_thumbnail_path: Option<String>,
    start_time: f64,
    end_time: Option<f64>,
    media_id: i64,
    media_filename: String,
    media_thumbnail_path: Option<String>,
}

/// `GET /api/search/scenes`: video scenes by text (CLIP).
pub async fn search_scenes(
    State(state): State<Arc<AppState>>,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<CursorPage<SceneSearchResult>>> {
    let q = QueryMap::parse(query.as_deref());
    let mut checks = Checks::new();
    let TextQuery {
        query,
        limit,
        cursor,
    } = text_query(&q, &mut checks);
    checks.finish()?;
    let filters = MediaFilters::parse(&q)?;
    let empty = || {
        Ok(Json(CursorPage {
            items: Vec::new(),
            next_cursor: None,
        }))
    };
    if query.is_empty() {
        return empty();
    }
    let _profile = state.profile_gate.read().await;
    let mut c = state.pool().begin().await?;
    let names = state.person_names.get(&mut c).await?;
    let (person_ids, search_text) = names.match_persons(&query);
    if search_text.is_empty() {
        return empty();
    }
    let (index, generation) = active_index(&state, &mut c).await?;
    let max_dist = state.settings().ai.search_max_distance(index.model);
    let scene_table = index.scenes();
    let cursor = index_cursor(cursor, &generation)?;
    let (rows, filtered_cursor) = if filters != MediaFilters::default() {
        let vec_blob = encode_text(&state, index, search_text).await?;
        let search = FilteredSearch {
            filters: &filters,
            people: &person_ids,
            text: &query,
            index,
            max_distance: max_dist,
        };
        let (hits, next) = search
            .page(
                &mut c,
                vec_blob,
                true,
                "relevance",
                limit,
                cursor.as_deref(),
            )
            .await?;
        (
            hits.into_iter()
                .map(|h| (h.hit_id, h.media_id, h.score))
                .collect::<Vec<_>>(),
            next,
        )
    } else {
        // "<distance>_<scene_id>"
        let (min_dist, cursor_id) = match cursor.as_deref().filter(|c| !c.is_empty()) {
            Some(cursor) => parse_distance_cursor(cursor)?,
            None => (0.0, 0),
        };
        let vec_blob = encode_text(&state, index, search_text).await?;

        let rows: Vec<(i64, i64, f64)> = if !person_ids.is_empty() {
            let media_filter = person_media_filter_sql(&person_ids);
            sqlx::query_as(AssertSqlSafe(format!(
                "SELECT scene_id, media_id, distance FROM ( SELECT se.scene_id, se.media_id, \
             vec_distance_L2(se.embedding, ?) AS distance FROM {scene_table} se \
             WHERE se.media_id IN ( {media_filter} ) ) ranked \
             WHERE distance < ? AND (distance > ? OR (distance = ? AND scene_id > ?)) \
             ORDER BY distance, scene_id LIMIT ?"
            )))
            .bind(&vec_blob)
            .bind(max_dist)
            .bind(min_dist)
            .bind(min_dist)
            .bind(cursor_id)
            .bind(limit.saturating_add(1))
            .fetch_all(&mut *c)
            .await?
        } else {
            let rows: Vec<(i64, i64, f64)> = sqlx::query_as(AssertSqlSafe(format!(
                "SELECT scene_id, media_id, distance FROM {scene_table} \
             WHERE embedding MATCH ? AND k = ? AND distance < ? AND distance > ? \
             ORDER BY distance"
            )))
            .bind(&vec_blob)
            .bind(MAX_KNN_RESULTS)
            .bind(max_dist)
            .bind(min_dist)
            .fetch_all(&mut *c)
            .await?;
            if cursor_id != 0 {
                rows.into_iter()
                    .filter(|r| {
                        r.2 > min_dist || ((r.2 - min_dist).abs() < 1e-9 && r.0 > cursor_id)
                    })
                    .collect()
            } else {
                rows
            }
        };
        (rows, None)
    };
    if rows.is_empty() {
        return empty();
    }
    let page = &rows[..py_head(rows.len(), limit)];
    let has_more = more_than(rows.len(), limit);
    let distances: HashMap<i64, f64> = page.iter().map(|r| (r.0, r.2)).collect();
    if page.is_empty() {
        // `Scene.id.in_([])` matches nothing
        return empty();
    }
    let mut sq = QueryBuilder::<Sqlite>::new(
        "SELECT scene.id AS scene_id, scene.thumbnail_path AS scene_thumbnail_path, \
         scene.start_time, scene.end_time, media.id AS media_id, \
         media.filename AS media_filename, media.thumbnail_path AS media_thumbnail_path \
         FROM scene JOIN media ON scene.media_id = media.id WHERE scene.id IN (",
    );
    let mut list = sq.separated(", ");
    for r in page {
        list.push_bind(r.0);
    }
    sq.push(")");
    let hits: Vec<SceneHit> = sq.build_query_as().fetch_all(&mut *c).await?;
    if hits.is_empty() {
        return empty();
    }
    let mut by_id: HashMap<i64, SceneHit> = hits.into_iter().map(|h| (h.scene_id, h)).collect();
    let items: Vec<SceneSearchResult> = page
        .iter()
        .filter_map(|r| by_id.remove(&r.0))
        .map(|h| SceneSearchResult {
            scene_id: h.scene_id,
            media_id: h.media_id,
            media_filename: h.media_filename,
            media_thumbnail_path: h.media_thumbnail_path,
            scene_thumbnail_path: h.scene_thumbnail_path,
            start_time: h.start_time,
            end_time: h.end_time,
            distance: distances.get(&h.scene_id).copied().unwrap_or(0.0),
        })
        .collect();
    let next_cursor = filtered_cursor.or_else(|| match items.last() {
        Some(last) if has_more => Some(format!("{}_{}", py_repr_f64(last.distance), last.scene_id)),
        _ => None,
    });
    Ok(Json(CursorPage {
        items,
        next_cursor: scope_cursor(next_cursor, &generation),
    }))
}

/// `name_contains_all_terms`: every whitespace-separated term somewhere in
/// the name (`LIKE`, escaped); `None` for a blank query.
pub(crate) fn name_terms(query: &str) -> Option<Vec<String>> {
    let terms: Vec<String> = query
        .split(py_is_space)
        .filter(|t| !t.is_empty())
        .map(|t| {
            let escaped = t
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_");
            format!("%{escaped}%")
        })
        .collect();
    (!terms.is_empty()).then_some(terms)
}

/// `GET /api/search/person`: persons by name, most appearances first.
pub async fn search_people(
    State(state): State<Arc<AppState>>,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<CursorPage<PersonRead>>> {
    let q = QueryMap::parse(query.as_deref());
    let mut checks = Checks::new();
    let TextQuery {
        query,
        limit,
        cursor,
    } = text_query(&q, &mut checks);
    checks.finish()?;
    let Some(terms) = name_terms(&query) else {
        return Ok(Json(CursorPage {
            items: Vec::new(),
            next_cursor: None,
        }));
    };
    const KEYS: [SortKey; 2] = [
        SortKey::new("coalesce(person.appearance_count, 0)", false, KeyKind::Int),
        SortKey::new("person.id", false, KeyKind::Int),
    ];
    let mut c = state.pool().acquire().await?;
    let (rows, next_cursor) = paginate::<PersonRow>(
        &mut c,
        PERSON_COLUMNS,
        "FROM person WHERE ",
        |q| {
            for (i, term) in terms.iter().enumerate() {
                if i > 0 {
                    q.push(" AND ");
                }
                q.push("lower(person.name) LIKE lower(")
                    .push_bind(term.clone())
                    .push(") ESCAPE '\\'");
            }
        },
        Page {
            keys: &KEYS,
            cursor: cursor.as_deref(),
            limit,
            tag: "",
        },
    )
    .await?;
    let items = person_reads(&mut c, &rows).await?;
    Ok(Json(CursorPage { items, next_cursor }))
}

/// `GET /api/search/tags`: tags by name with counts and collage previews.
pub async fn search_tags(
    State(state): State<Arc<AppState>>,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<CursorPage<TagSearchHit>>> {
    let q = QueryMap::parse(query.as_deref());
    let mut checks = Checks::new();
    let TextQuery {
        query,
        limit,
        cursor,
    } = text_query(&q, &mut checks);
    let sort = super::tags::tag_sort(&q, &mut checks);
    checks.finish()?;
    if query.is_empty() {
        return Ok(Json(CursorPage {
            items: Vec::new(),
            next_cursor: None,
        }));
    }
    let mut c = state.pool().acquire().await?;
    let (tags, next_cursor) = paginate_with_lookahead::<TagSimple>(
        &mut c,
        "tag.id, tag.name",
        "FROM tag WHERE ",
        |q| {
            q.push("lower(tag.name) LIKE lower(")
                .push_bind(format!("%{query}%"))
                .push(")");
        },
        super::tags::tag_page(&sort, cursor.as_deref(), limit),
    )
    .await?;
    let items = tag_search_reads(&mut c, &tags).await?;
    Ok(Json(CursorPage { items, next_cursor }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_slices_and_ints() {
        assert_eq!(py_head(5, 3), 3);
        assert_eq!(py_head(2, 3), 2);
        assert_eq!(py_head(5, 0), 0);
        assert_eq!(py_head(5, -1), 4);
        assert_eq!(py_head(2, -5), 0);
        assert!(more_than(3, -1));
        assert_eq!(python_int(" +1_2 "), Some(12));
        assert_eq!(python_int("12.0"), None);
        assert_eq!(python_int("1__2"), None);
        assert_eq!(python_int("_1"), None);
    }

    #[test]
    fn distance_cursors() {
        assert_eq!(
            parse_distance_cursor("1.2999440431594849_236").unwrap(),
            (1.2999440431594849, 236)
        );
        assert_eq!(parse_distance_cursor("1e-3_5").unwrap(), (0.001, 5));
        assert!(parse_distance_cursor("abc").is_err());
        assert!(parse_distance_cursor("x_1").is_err());
        assert_eq!(py_repr_f64(1.2999440431594849), "1.2999440431594849");
    }

    #[test]
    fn person_filters() {
        assert_eq!(
            person_media_filter_sql(&[3]),
            "(SELECT media_id FROM face WHERE person_id = 3 \
             UNION SELECT media_id FROM personmedialink WHERE person_id = 3)"
        );
        assert!(person_media_filter_sql(&[1, 2]).contains("INTERSECT"));
        assert_eq!(
            name_terms(" a_b  c "),
            Some(vec!["%a\\_b%".into(), "%c%".into()])
        );
        assert_eq!(name_terms("   "), None);
    }
}
