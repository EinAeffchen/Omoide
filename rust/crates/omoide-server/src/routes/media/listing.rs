//! `app/api/media/listing.py`: paged media lists (all, images, videos,
//! favorites) and map locations.

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::Json;
use axum::extract::{RawQuery, State};
use serde::Serialize;
use sqlx::{QueryBuilder, Sqlite};

use super::folders::normalize_relative_path;
use crate::error::ApiResult;
use crate::models::{CursorPage, MediaPreview, MediaPreviewRow, PREVIEW_COLUMNS};
use crate::pagination::{KeyKind, Page, SortKey, paginate};
use crate::params::{Checks, QueryMap};
use crate::state::AppState;

const MEDIA_SORTS: [&str; 13] = [
    "newest",
    "latest",
    "oldest",
    "imported_asc",
    "name_asc",
    "name_desc",
    "resolution_desc",
    "resolution_asc",
    "duration_desc",
    "duration_asc",
    "size_desc",
    "size_asc",
    "views_desc",
];

fn media_sort_keys(sort: &str) -> [SortKey; 2] {
    let (column, ascending, kind) = match sort {
        "newest" => ("media.created_at", false, KeyKind::DateTime),
        "oldest" => ("media.created_at", true, KeyKind::DateTime),
        "imported_asc" => ("media.inserted_at", true, KeyKind::DateTime),
        "name_asc" => ("media.filename", true, KeyKind::Text),
        "name_desc" => ("media.filename", false, KeyKind::Text),
        "resolution_desc" => (
            "COALESCE(media.width * media.height, 0)",
            false,
            KeyKind::Int,
        ),
        "resolution_asc" => (
            "COALESCE(media.width * media.height, 0)",
            true,
            KeyKind::Int,
        ),
        "duration_desc" => ("COALESCE(media.duration, 0)", false, KeyKind::Float),
        "duration_asc" => ("COALESCE(media.duration, 0)", true, KeyKind::Float),
        "size_desc" => ("media.size", false, KeyKind::Int),
        "size_asc" => ("media.size", true, KeyKind::Int),
        "views_desc" => ("media.views", false, KeyKind::Int),
        _ => ("media.inserted_at", false, KeyKind::DateTime),
    };
    [
        SortKey::new(column, ascending, kind),
        SortKey::new("media.id", ascending, KeyKind::Int),
    ]
}

/// `media_newest_first()`: capture time, newest first (cursor tag `""`).
pub(crate) const NEWEST_FIRST: [SortKey; 2] = [
    SortKey::new("media.created_at", false, KeyKind::DateTime),
    SortKey::new("media.id", false, KeyKind::Int),
];

pub(crate) const USABLE_COVER: &str = "media.missing_since IS NULL AND \
    media.processing_error IS NULL AND trim(media.thumbnail_path) <> ''";

/// The trimmed, non-empty `tags` values. Each is one tag name or, when no tag
/// has exactly that name, a comma-separated list (see [`bind_tag_filters`]).
pub(crate) fn tag_filters(query: &QueryMap) -> BTreeSet<&str> {
    query
        .get_all("tags")
        .into_iter()
        .map(str::trim)
        .filter(|tag| !tag.is_empty())
        .collect()
}

/// Media carrying any of the filter tags, each media once. An exact tag
/// name wins, so names containing commas stay filterable; otherwise a value
/// is split on commas as the parameter's documentation describes.
pub(crate) fn bind_tag_filters(query: &mut QueryBuilder<Sqlite>, tags: &BTreeSet<&str>) {
    if tags.is_empty() {
        return;
    }
    query.push(
        " AND EXISTS (SELECT 1 FROM mediataglink JOIN tag ON tag.id = mediataglink.tag_id \
         WHERE mediataglink.media_id = media.id AND (",
    );
    for (i, &value) in tags.iter().enumerate() {
        if i > 0 {
            query.push(" OR ");
        }
        query.push("tag.name = ").push_bind(value.to_owned());
        let parts: BTreeSet<&str> = value
            .split(',')
            .map(str::trim)
            .filter(|part| !part.is_empty() && *part != value)
            .collect();
        if parts.is_empty() {
            continue;
        }
        query
            .push(" OR (NOT EXISTS (SELECT 1 FROM tag AS exact WHERE exact.name = ")
            .push_bind(value.to_owned())
            .push(") AND tag.name IN (");
        let mut list = query.separated(", ");
        for part in parts {
            list.push_bind(part.to_owned());
        }
        query.push("))");
    }
    query.push("))");
}

/// A page of [`MediaPreview`]s.
pub(crate) async fn preview_page(
    state: &AppState,
    from_where: &str,
    bind_where: impl FnOnce(&mut QueryBuilder<Sqlite>),
    keys: &[SortKey],
    cursor: Option<&str>,
    limit: i64,
    tag: &str,
) -> ApiResult<Json<CursorPage<MediaPreview>>> {
    let mut c = state.pool().acquire().await?;
    let (rows, next_cursor) = paginate::<MediaPreviewRow>(
        &mut c,
        PREVIEW_COLUMNS,
        from_where,
        bind_where,
        Page {
            keys,
            cursor,
            limit,
            tag,
        },
    )
    .await?;
    Ok(Json(CursorPage {
        items: rows.into_iter().map(MediaPreview::from).collect(),
        next_cursor,
    }))
}

/// `GET /api/media/`.
pub async fn list_media(
    State(state): State<Arc<AppState>>,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<CursorPage<MediaPreview>>> {
    let q = QueryMap::parse(query.as_deref());
    let mut checks = Checks::new();
    let tags = tag_filters(&q);
    let person_id = checks.query_int(&q, "person_id");
    let folder = q.get("folder").map(str::to_owned);
    let recursive = if q.get("recursive").is_some() {
        checks.query_bool(&q, "recursive")
    } else {
        Some(true)
    };
    let camera_make = q.get("camera_make").map(str::to_owned);
    let camera_model = q.get("camera_model").map(str::to_owned);
    let sort = checks.query_literal(&q, "sort", &MEDIA_SORTS, "newest");
    let cursor = q.get("cursor").map(str::to_owned);
    let limit = checks.query_int_in(&q, "limit", 100, Some(1), Some(200));
    checks.finish()?;
    let (recursive, sort, limit) = (
        recursive.unwrap_or(true),
        sort.unwrap_or_default(),
        limit.unwrap_or(100),
    );
    let normalized_folder = match &folder {
        Some(f) => Some(normalize_relative_path(Some(f))?),
        None => None,
    };

    let mut from = String::from("FROM media");
    let camera_make = camera_make.filter(|s| !s.is_empty());
    let camera_model = camera_model.filter(|s| !s.is_empty());
    if camera_make.is_some() || camera_model.is_some() {
        from.push_str(" JOIN exifdata ON exifdata.media_id = media.id");
    }
    from.push_str(" WHERE media.processing_error IS NULL");
    let person_id = person_id.filter(|&p| p != 0);

    let bind = |q: &mut QueryBuilder<Sqlite>| {
        bind_tag_filters(q, &tags);
        if let Some(make) = &camera_make {
            q.push(" AND exifdata.make = ").push_bind(make.clone());
        }
        if let Some(model) = &camera_model {
            q.push(" AND exifdata.model = ").push_bind(model.clone());
        }
        let path = "replace(media.path, '\\', '/')";
        if let Some(folder) = &normalized_folder {
            if !folder.is_empty() {
                let prefix = format!("{folder}/");
                q.push(format!(" AND {path} LIKE "))
                    .push_bind(format!("{prefix}%"));
                if !recursive {
                    q.push(format!(" AND NOT ({path} LIKE "))
                        .push_bind(format!("{prefix}%/%"))
                        .push(")");
                }
            } else if !recursive {
                q.push(format!(" AND NOT ({path} LIKE '%/%')"));
            }
        }
        if let Some(pid) = person_id {
            q.push(
                " AND media.id IN (SELECT anon_1.media_id FROM \
                 (SELECT face.media_id AS media_id FROM face WHERE face.person_id = ",
            )
            .push_bind(pid)
            .push(
                " UNION ALL SELECT personmedialink.media_id AS media_id FROM personmedialink \
                 WHERE personmedialink.person_id = ",
            )
            .push_bind(pid)
            .push(") AS anon_1)");
        }
    };
    preview_page(
        &state,
        &from,
        bind,
        &media_sort_keys(&sort),
        cursor.as_deref(),
        limit,
        &sort,
    )
    .await
}

/// `MediaLocation`.
#[derive(Debug, Serialize)]
pub struct MediaLocation {
    pub id: i64,
    pub latitude: f64,
    pub longitude: f64,
    pub thumbnail: String,
}

/// `GET /api/media/locations`: at most 5000, inside the box when all four
/// bounds are given.
pub async fn list_locations(
    State(state): State<Arc<AppState>>,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<Vec<MediaLocation>>> {
    let q = QueryMap::parse(query.as_deref());
    let mut checks = Checks::new();
    let north = checks.query_float(&q, "north");
    let south = checks.query_float(&q, "south");
    let east = checks.query_float(&q, "east");
    let west = checks.query_float(&q, "west");
    checks.finish()?;

    let mut b = QueryBuilder::<Sqlite>::new(
        "SELECT media.id, media.thumbnail_path, exifdata.lat AS latitude, \
         exifdata.lon AS longitude FROM media JOIN exifdata ON exifdata.media_id = media.id \
         WHERE exifdata.lat IS NOT NULL AND exifdata.lon IS NOT NULL",
    );
    if let (Some(n), Some(s), Some(e), Some(w)) = (north, south, east, west) {
        b.push(" AND exifdata.lat >= ").push_bind(s);
        b.push(" AND exifdata.lat <= ").push_bind(n);
        b.push(" AND exifdata.lon >= ").push_bind(w);
        b.push(" AND exifdata.lon <= ").push_bind(e);
    }
    b.push(" LIMIT ").push_bind(5000_i64);
    let rows: Vec<(i64, Option<String>, f64, f64)> =
        b.build_query_as().fetch_all(&state.pool()).await?;
    Ok(Json(
        rows.into_iter()
            .map(|(id, thumb, latitude, longitude)| MediaLocation {
                id,
                latitude,
                longitude,
                thumbnail: thumb
                    .filter(|t| !t.is_empty())
                    .unwrap_or_else(|| format!("{id}.jpg")),
            })
            .collect(),
    ))
}

/// Library filters run before keyset pagination, including on later pages.
async fn filtered_library(
    state: &AppState,
    query: Option<&str>,
    collection: &str,
) -> ApiResult<Json<CursorPage<MediaPreview>>> {
    let q = QueryMap::parse(query);
    let mut checks = Checks::new();
    let limit = checks.query_int_in(&q, "limit", 50, Some(1), Some(200));
    let default_sort = if collection == "videos" {
        "latest"
    } else {
        "newest"
    };
    let sort = checks.query_literal(&q, "sort", &MEDIA_SORTS, default_sort);
    let orientation = checks.query_literal(
        &q,
        "orientation",
        &["any", "landscape", "portrait", "square"],
        "any",
    );
    let favorite = checks.query_bool(&q, "favorite");
    let ranges = ["min_pixels", "max_pixels", "min_duration", "max_duration"]
        .map(|key| checks.query_float(&q, key));
    checks.finish()?;
    if ranges.iter().flatten().any(|v| !v.is_finite() || *v < 0.0) {
        return Err(crate::error::ApiError::bad_request(
            "Filter bounds must be finite and nonnegative",
        ));
    }
    if ranges[0].zip(ranges[1]).is_some_and(|(a, b)| a > b)
        || ranges[2].zip(ranges[3]).is_some_and(|(a, b)| a > b)
    {
        return Err(crate::error::ApiError::bad_request(
            "Minimum filter bound exceeds maximum",
        ));
    }
    let sort = sort.unwrap_or_default();
    let from = match collection {
        "images" => "FROM media WHERE media.duration IS NULL AND media.processing_error IS NULL",
        "videos" => {
            "FROM media WHERE media.duration IS NOT NULL AND media.processing_error IS NULL"
        }
        _ => "FROM media WHERE media.is_favorite = 1 AND media.processing_error IS NULL",
    };
    let filename = q
        .get("filename")
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let filter_tag =
        serde_json::to_string(&(collection, &sort, &orientation, favorite, ranges, &filename))
            .expect("serializable library filters");
    let bind = |b: &mut QueryBuilder<Sqlite>| {
        for (value, expr) in ranges.into_iter().zip([
            " AND media.width * media.height >= ",
            " AND media.width * media.height <= ",
            " AND media.duration >= ",
            " AND media.duration <= ",
        ]) {
            if let Some(value) = value {
                b.push(expr).push_bind(value);
            }
        }
        match orientation.as_deref() {
            Some("landscape") => {
                b.push(" AND media.width > media.height");
            }
            Some("portrait") => {
                b.push(" AND media.width < media.height");
            }
            Some("square") => {
                b.push(" AND media.width = media.height");
            }
            _ => {}
        }
        if let Some(favorite) = favorite {
            b.push(" AND media.is_favorite = ").push_bind(favorite);
        }
        if let Some(filename) = filename {
            b.push(" AND instr(lower(media.filename), lower(")
                .push_bind(filename)
                .push(")) > 0");
        }
    };
    // Preserve legacy cursor tags for requests without any new filters.
    let filtered = [
        "min_pixels",
        "max_pixels",
        "min_duration",
        "max_duration",
        "orientation",
        "favorite",
        "filename",
    ]
    .iter()
    .any(|key| q.get(key).is_some());
    let tag = if filtered {
        filter_tag
    } else if collection == "videos" && q.get("sort").is_none() {
        String::new()
    } else {
        sort.clone()
    };
    preview_page(
        state,
        from,
        bind,
        &media_sort_keys(&sort),
        q.get("cursor"),
        limit.unwrap_or(50),
        &tag,
    )
    .await
}

pub async fn list_images(
    State(state): State<Arc<AppState>>,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<CursorPage<MediaPreview>>> {
    filtered_library(&state, query.as_deref(), "images").await
}
pub async fn list_videos(
    State(state): State<Arc<AppState>>,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<CursorPage<MediaPreview>>> {
    filtered_library(&state, query.as_deref(), "videos").await
}
pub async fn list_favorites(
    State(state): State<Arc<AppState>>,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<CursorPage<MediaPreview>>> {
    filtered_library(&state, query.as_deref(), "favorites").await
}
