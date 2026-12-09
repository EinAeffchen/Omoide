//! `app/api/media/listing.py`: paged media lists (all, images, videos,
//! favorites) and map locations.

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

const MEDIA_SORTS: [&str; 2] = ["newest", "latest"];

/// `_media_sort_keys`: "newest" by capture time, "latest" by import time.
fn media_sort_keys(sort: &str) -> [SortKey; 2] {
    let column = if sort == "newest" {
        "media.created_at"
    } else {
        "media.inserted_at"
    };
    [
        SortKey::new(column, false, KeyKind::DateTime),
        SortKey::new("media.id", false, KeyKind::Int),
    ]
}

/// `media_newest_first()`: capture time, newest first (cursor tag `""`).
pub(crate) const NEWEST_FIRST: [SortKey; 2] = [
    SortKey::new("media.created_at", false, KeyKind::DateTime),
    SortKey::new("media.id", false, KeyKind::Int),
];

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
    let tags: Vec<String> = q.get_all("tags").into_iter().map(str::to_owned).collect();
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
    if !tags.is_empty() {
        from.push_str(
            " JOIN mediataglink AS mediataglink_1 ON media.id = mediataglink_1.media_id \
             JOIN tag ON tag.id = mediataglink_1.tag_id",
        );
    }
    let camera_make = camera_make.filter(|s| !s.is_empty());
    let camera_model = camera_model.filter(|s| !s.is_empty());
    if camera_make.is_some() || camera_model.is_some() {
        from.push_str(" JOIN exifdata ON exifdata.media_id = media.id");
    }
    from.push_str(" WHERE media.processing_error IS NULL");
    let person_id = person_id.filter(|&p| p != 0);

    let bind = |q: &mut QueryBuilder<Sqlite>| {
        if !tags.is_empty() {
            q.push(" AND tag.name IN (");
            let mut list = q.separated(", ");
            for t in &tags {
                list.push_bind(t.clone());
            }
            q.push(")");
        }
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

/// `GET /api/media/images`: media without a duration.
pub async fn list_images(
    State(state): State<Arc<AppState>>,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<CursorPage<MediaPreview>>> {
    let q = QueryMap::parse(query.as_deref());
    let mut checks = Checks::new();
    let limit = checks.query_int_in(&q, "limit", 50, Some(1), Some(200));
    let sort = checks.query_literal(&q, "sort", &MEDIA_SORTS, "newest");
    let cursor = q.get("cursor").map(str::to_owned);
    checks.finish()?;
    let (limit, sort) = (limit.unwrap_or(50), sort.unwrap_or_default());
    preview_page(
        &state,
        "FROM media WHERE media.duration IS NULL AND media.processing_error IS NULL",
        |_| {},
        &media_sort_keys(&sort),
        cursor.as_deref(),
        limit,
        &sort,
    )
    .await
}

/// `GET /api/media/videos`: media with a duration, newest import first.
pub async fn list_videos(
    State(state): State<Arc<AppState>>,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<CursorPage<MediaPreview>>> {
    let q = QueryMap::parse(query.as_deref());
    let mut checks = Checks::new();
    let limit = checks.query_int_in(&q, "limit", 50, Some(1), Some(200));
    let cursor = q.get("cursor").map(str::to_owned);
    checks.finish()?;
    preview_page(
        &state,
        "FROM media WHERE media.duration IS NOT NULL AND media.processing_error IS NULL",
        |_| {},
        &media_sort_keys("latest"),
        cursor.as_deref(),
        limit.unwrap_or(50),
        "",
    )
    .await
}

/// `GET /api/media/favorites`.
pub async fn list_favorites(
    State(state): State<Arc<AppState>>,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<CursorPage<MediaPreview>>> {
    let q = QueryMap::parse(query.as_deref());
    let mut checks = Checks::new();
    let limit = checks.query_int_in(&q, "limit", 50, Some(1), Some(200));
    let sort = checks.query_literal(&q, "sort", &MEDIA_SORTS, "newest");
    let cursor = q.get("cursor").map(str::to_owned);
    checks.finish()?;
    let (limit, sort) = (limit.unwrap_or(50), sort.unwrap_or_default());
    preview_page(
        &state,
        "FROM media WHERE media.is_favorite = 1 AND media.processing_error IS NULL",
        |_| {},
        &media_sort_keys(&sort),
        cursor.as_deref(),
        limit,
        &sort,
    )
    .await
}
