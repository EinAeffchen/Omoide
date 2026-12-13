//! `app/api/media/core.py`: one media (detail, delete, similar, location,
//! favorite, XMP export).

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path as UrlPath, RawQuery, State};
use axum::http::HeaderMap;
use axum::response::Response;
use omoide_media::conversion::existing_converted_copy;
use omoide_media::geotag::{GeotagError, update_exif_gps};
use omoide_media::xmp::XmpError;
use omoide_tasks::media_processing::delete_record;
use omoide_tasks::sidecars::{ExportError, export_media_sidecar, sync_sidecar};
use serde::Serialize;
use sqlx::SqliteConnection;

use crate::body::Body;
use crate::error::{ApiError, ApiResult};
use crate::models::{
    Face, FaceRow, MediaPreview, MediaPreviewRow, MediaRead, PERSON_COLUMNS, PREVIEW_COLUMNS,
    PersonRead, PersonRow, faces_where, media_read, media_read_row, person_reads,
};
use crate::params::{Checks, QueryMap};
use crate::routes::no_content;
use crate::routes::with_session;
use crate::state::AppState;

fn media_not_found() -> ApiError {
    ApiError::not_found("Media not found")
}

fn path_id(raw: &str) -> ApiResult<i64> {
    let mut checks = Checks::new();
    let id = checks.path_int("media_id", raw);
    checks.finish()?;
    Ok(id.unwrap_or_default())
}

/// `MediaDetail`.
#[derive(Debug, Serialize)]
pub struct MediaDetail {
    pub media: MediaRead,
    pub persons: Vec<PersonRead>,
    pub faces: Vec<Face>,
    pub orphans: Vec<Face>,
    pub converted_available: bool,
    pub tinge_available: bool,
}

/// `GET /api/media/{media_id}`.
pub async fn get_media(
    State(state): State<Arc<AppState>>,
    UrlPath(media_id): UrlPath<String>,
) -> ApiResult<Json<MediaDetail>> {
    let media_id = path_id(&media_id)?;
    let mut c = state.pool().acquire().await?;
    // The persons of the media's faces, grouped (SQLite orders the groups).
    let rows: Vec<FacePersonRow> = sqlx::query_as(
        "SELECT media.id, person.id AS id_1, person.name, person.is_favorite AS is_favorite_1, \
             person.profile_face_id, person.appearance_count FROM media \
             LEFT OUTER JOIN face ON media.id = face.media_id \
             LEFT OUTER JOIN person ON person.id = face.person_id \
             LEFT OUTER JOIN face AS face_1 ON person.profile_face_id = face_1.id \
             WHERE media.id = ? GROUP BY person.id",
    )
    .bind(media_id)
    .fetch_all(&mut *c)
    .await?;
    if rows.is_empty() {
        return Err(media_not_found());
    }
    let mut seen: HashSet<i64> = HashSet::new();
    let mut persons: Vec<PersonRow> = Vec::new();
    for (_, id, name, is_favorite, profile_face_id, appearance_count) in rows {
        if let Some(id) = id
            && seen.insert(id)
        {
            persons.push(PersonRow {
                id,
                name,
                is_favorite: is_favorite.unwrap_or(false),
                profile_face_id,
                appearance_count,
            });
        }
    }
    // The media and its tags (`selectinload(Media.tags)`).
    let row = media_read_row(&mut c, media_id)
        .await?
        .ok_or_else(media_not_found)?;
    let tags = sqlx::query_as(
        "SELECT tag.id, tag.name FROM media AS media_1 \
         JOIN mediataglink AS mediataglink_1 ON media_1.id = mediataglink_1.media_id \
         JOIN tag ON tag.id = mediataglink_1.tag_id WHERE media_1.id IN (?)",
    )
    .bind(media_id)
    .fetch_all(&mut *c)
    .await?;
    let manual_ids: Vec<i64> = sqlx::query_scalar(
        "SELECT personmedialink.person_id FROM personmedialink WHERE personmedialink.media_id = ?",
    )
    .bind(media_id)
    .fetch_all(&mut *c)
    .await?;
    if !manual_ids.is_empty() {
        let mut q = sqlx::QueryBuilder::<sqlx::Sqlite>::new(format!(
            "SELECT {PERSON_COLUMNS} FROM person WHERE person.id IN ("
        ));
        let mut list = q.separated(", ");
        for id in &manual_ids {
            list.push_bind(*id);
        }
        q.push(")");
        let manual: Vec<PersonRow> = q.build_query_as().fetch_all(&mut *c).await?;
        for p in manual {
            if seen.insert(p.id) {
                persons.push(p);
            }
        }
    }
    let persons = person_reads(&mut c, &persons).await?;
    let orphans = faces_where(
        &mut c,
        "face.media_id = ? AND face.person_id IS NULL",
        media_id,
    )
    .await?;
    let mut media = media_read(&mut c, row).await?;
    media.tags = tags;
    let settings = state.settings();
    let general = &settings.general;
    Ok(Json(MediaDetail {
        converted_available: existing_converted_copy(&general.omoide_dir(), media.id).is_some(),
        tinge_available: !general.tinge_executable.is_empty() && !general.is_docker,
        media,
        persons,
        faces: Vec::new(),
        orphans: orphans.iter().map(FaceRow::model).collect(),
    }))
}

/// `DELETE /api/media/{media_id}`: the record and everything referencing
/// it; the file stays.
pub async fn delete_media_record(
    State(state): State<Arc<AppState>>,
    UrlPath(media_id): UrlPath<String>,
) -> ApiResult<Response> {
    let media_id = path_id(&media_id)?;
    let deleted = with_session(&state, move |s, ctx| {
        delete_record(ctx, s, media_id).map_err(ApiError::internal)
    })
    .await?;
    if !deleted {
        return Err(media_not_found());
    }
    Ok(no_content())
}

/// `DELETE /api/media/{media_id}/file`: the record, the original and its
/// thumbnail (`app/records.py::delete_file`).
pub async fn delete_media_file(
    State(state): State<Arc<AppState>>,
    UrlPath(media_id): UrlPath<String>,
) -> ApiResult<Response> {
    let media_id = path_id(&media_id)?;
    let row: Option<(String, Option<String>)> =
        sqlx::query_as("SELECT path, thumbnail_path FROM media WHERE id = ?")
            .bind(media_id)
            .fetch_optional(&state.pool())
            .await?;
    let Some((path, thumbnail_path)) = row else {
        return Err(media_not_found());
    };
    let original = Path::new(&path).to_path_buf();
    if let Err(e) = state
        .settings()
        .general
        .ensure_media_path_writable(&original)
    {
        return Err(ApiError::forbidden(e.to_string()));
    }
    with_session(&state, move |s, ctx| {
        if !delete_record(ctx, s, media_id).map_err(ApiError::internal)? {
            return Err(media_not_found());
        }
        let thumb = ctx
            .thumb_dir()
            .join(thumbnail_path.unwrap_or_else(|| format!("{media_id}.jpg")));
        for (what, p) in [("original file", &original), ("thumbnail", &thumb)] {
            if let Err(e) = std::fs::remove_file(p)
                && e.kind() != std::io::ErrorKind::NotFound
            {
                tracing::warn!("Failed to delete {what} {}: {e}", p.display());
            }
        }
        Ok(())
    })
    .await?;
    Ok(no_content())
}

/// `GET /api/media/{media_id}/get-similar?k=`: nearest CLIP neighbours
/// closer than `2 - min_similarity_dist`, nearest first.
pub async fn get_similar_media(
    State(state): State<Arc<AppState>>,
    UrlPath(media_id): UrlPath<String>,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<Vec<MediaPreview>>> {
    let q = QueryMap::parse(query.as_deref());
    let mut checks = Checks::new();
    let media_id = checks.path_int("media_id", &media_id);
    let k = checks.query_int(&q, "k");
    checks.finish()?;
    let (media_id, k) = (media_id.unwrap_or_default(), k.unwrap_or(8));
    let _profile = state.profile_gate.read().await;
    let mut c = state.pool().begin().await?;
    let (index, _) = crate::routes::search::active_index(&state, &mut c).await?;
    let media_table = index.media();
    let has: Option<i64> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT 1 FROM {media_table} WHERE media_id = ?"
    )))
    .bind(media_id)
    .fetch_optional(&mut *c)
    .await?;
    if has.is_none() {
        return Err(ApiError::not_found("No embedding found for this media"));
    }
    let max_dist = 2.0 - state.settings().ai.min_similarity_dist;
    let ids: Vec<i64> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT media_id FROM {media_table} WHERE embedding MATCH \
         (SELECT embedding FROM {media_table} WHERE media_id = ?) \
         AND media_id != ? AND k = ? AND distance < ? ORDER BY distance"
    )))
    .bind(media_id)
    .bind(media_id)
    .bind(k + 1)
    .bind(max_dist)
    .fetch_all(&mut *c)
    .await?;
    if ids.is_empty() {
        return Ok(Json(Vec::new()));
    }
    let mut b = sqlx::QueryBuilder::<sqlx::Sqlite>::new(format!(
        "SELECT {PREVIEW_COLUMNS} FROM media WHERE media.id IN ("
    ));
    let mut list = b.separated(", ");
    for id in &ids {
        list.push_bind(*id);
    }
    b.push(")");
    let rows: Vec<MediaPreviewRow> = b.build_query_as().fetch_all(&mut *c).await?;
    let mut by_id: std::collections::HashMap<i64, MediaPreviewRow> =
        rows.into_iter().map(|r| (r.id, r)).collect();
    Ok(Json(
        ids.iter()
            .filter_map(|id| by_id.remove(id))
            .map(MediaPreview::from)
            .collect(),
    ))
}

/// `MediaRead` of one media.
async fn read_media(c: &mut SqliteConnection, media_id: i64) -> ApiResult<MediaRead> {
    let row = media_read_row(c, media_id)
        .await?
        .ok_or_else(media_not_found)?;
    Ok(media_read(c, row).await?)
}

type ExifLocation = (
    Option<f64>,
    Option<f64>,
    bool,
    Option<String>,
    Option<String>,
);

/// `(exifdata.id, lat, lon, location_set_manually, city, country)`.
type StoredLocation = (
    i64,
    Option<f64>,
    Option<f64>,
    bool,
    Option<String>,
    Option<String>,
);

/// `media.id` and the grouped person columns of `get_media`.
type FacePersonRow = (
    i64,
    Option<i64>,
    Option<String>,
    Option<bool>,
    Option<i64>,
    Option<i64>,
);

/// `PATCH /api/media/{media_id}/geolocation`: stores a manual location
/// (the place name is cleared for geocoding) and, when enabled, writes it
/// into the file or its sidecar. A failed write leaves the database as it
/// was (Python rolls back).
pub async fn update_geolocation(
    State(state): State<Arc<AppState>>,
    UrlPath(media_id): UrlPath<String>,
    headers: HeaderMap,
    bytes: Bytes,
) -> ApiResult<Json<MediaRead>> {
    let mut checks = Checks::new();
    let media_id = checks.path_int("media_id", &media_id);
    let body = Body::parse(&headers, &bytes, &mut checks)?;
    let latitude = body.float(&mut checks, "latitude");
    let longitude = body.float(&mut checks, "longitude");
    checks.finish()?;
    let (media_id, lat, lon) = (
        media_id.unwrap_or_default(),
        latitude.unwrap_or_default(),
        longitude.unwrap_or_default(),
    );
    let path: Option<String> = sqlx::query_scalar("SELECT path FROM media WHERE id = ?")
        .bind(media_id)
        .fetch_optional(&state.pool())
        .await?;
    let Some(path) = path else {
        return Err(media_not_found());
    };
    let settings = state.settings();
    let general = &settings.general;
    let write_to_file = general.write_location_to_files || general.write_xmp_sidecars;
    if write_to_file && let Err(e) = general.ensure_media_path_writable(Path::new(&path)) {
        return Err(ApiError::forbidden(e.to_string()));
    }

    let mut c = state.pool().acquire().await?;
    let old: Option<StoredLocation> = sqlx::query_as(
        "SELECT id, lat, lon, location_set_manually, city, country FROM exifdata \
             WHERE media_id = ? LIMIT 1",
    )
    .bind(media_id)
    .fetch_optional(&mut *c)
    .await?;
    match &old {
        Some((id, ..)) => {
            sqlx::query(
                "UPDATE exifdata SET lat = ?, lon = ?, location_set_manually = 1, city = NULL, \
                 country = NULL WHERE id = ?",
            )
            .bind(lat)
            .bind(lon)
            .bind(id)
            .execute(&mut *c)
            .await?;
        }
        None => {
            sqlx::query(
                "INSERT INTO exifdata (media_id, lat, lon, location_set_manually, extracted) \
                 VALUES (?, ?, ?, 1, 1)",
            )
            .bind(media_id)
            .bind(lat)
            .bind(lon)
            .execute(&mut *c)
            .await?;
        }
    }
    drop(c);

    if write_to_file {
        let sidecars = general.write_xmp_sidecars;
        let file = path.clone();
        let written = with_session(&state, move |s, ctx| {
            Ok(if sidecars {
                export_media_sidecar(ctx, s, media_id).map_err(|e| match e {
                    ExportError::Xmp(XmpError::Permission(m)) => (Some(m), String::new()),
                    other => (None, other.to_string()),
                })
            } else {
                let general = &ctx.settings.general;
                let ensure = |p: &Path| {
                    general
                        .ensure_media_path_writable(p)
                        .map_err(|e| e.to_string())
                };
                update_exif_gps(Path::new(&file), lon, lat, &ensure)
                    .map(drop)
                    .map_err(|e| match e {
                        GeotagError::Permission(m) => (Some(m), String::new()),
                        GeotagError::Io(io)
                            if io.kind() == std::io::ErrorKind::PermissionDenied =>
                        {
                            (Some("Permission denied".into()), String::new())
                        }
                        other => (None, other.to_string()),
                    })
            })
        })
        .await?;
        if let Err((permission, other)) = written {
            restore_location(
                &state,
                media_id,
                old.map(|(id, a, b, m, ci, co)| (id, (a, b, m, ci, co))),
            )
            .await?;
            return Err(match permission {
                Some(reason) => ApiError::forbidden(format!(
                    "Cannot write location data to {path}: {reason}. The file or its folder is \
                     not writable for Omoide (check the file's permissions and that the volume \
                     is mounted read-write)."
                )),
                None => ApiError::internal(other),
            });
        }
    }
    let mut c = state.pool().acquire().await?;
    Ok(Json(read_media(&mut c, media_id).await?))
}

/// Undoes [`update_geolocation`]'s database change.
async fn restore_location(
    state: &AppState,
    media_id: i64,
    old: Option<(i64, ExifLocation)>,
) -> ApiResult<()> {
    let pool = state.pool();
    match old {
        Some((id, (lat, lon, manual, city, country))) => {
            sqlx::query(
                "UPDATE exifdata SET lat = ?, lon = ?, location_set_manually = ?, city = ?, \
                 country = ? WHERE id = ?",
            )
            .bind(lat)
            .bind(lon)
            .bind(manual)
            .bind(city)
            .bind(country)
            .bind(id)
            .execute(&pool)
            .await?;
        }
        None => {
            sqlx::query("DELETE FROM exifdata WHERE media_id = ?")
                .bind(media_id)
                .execute(&pool)
                .await?;
        }
    }
    Ok(())
}

/// `PATCH /api/media/{media_id}/favorite`: a favorite gets at least one
/// star, an unfavored media rating 0; the sidecar follows when enabled.
pub async fn update_favorite(
    State(state): State<Arc<AppState>>,
    UrlPath(media_id): UrlPath<String>,
    headers: HeaderMap,
    bytes: Bytes,
) -> ApiResult<Json<MediaRead>> {
    let mut checks = Checks::new();
    let media_id = checks.path_int("media_id", &media_id);
    let body = Body::parse(&headers, &bytes, &mut checks)?;
    let is_favorite = body.bool(&mut checks, "is_favorite");
    checks.finish()?;
    let (media_id, is_favorite) = (media_id.unwrap_or_default(), is_favorite.unwrap_or(false));
    let rating: Option<Option<i64>> = sqlx::query_scalar("SELECT rating FROM media WHERE id = ?")
        .bind(media_id)
        .fetch_optional(&state.pool())
        .await?;
    let Some(rating) = rating else {
        return Err(media_not_found());
    };
    let rating = if is_favorite {
        rating.unwrap_or(0).max(1)
    } else {
        0
    };
    sqlx::query("UPDATE media SET is_favorite = ?, rating = ? WHERE id = ?")
        .bind(is_favorite)
        .bind(rating)
        .bind(media_id)
        .execute(&state.pool())
        .await?;
    with_session(&state, move |s, ctx| {
        if let Err(e) = sync_sidecar(ctx, s, media_id) {
            tracing::warn!("Could not write the XMP sidecar of media {media_id}: {e}");
        }
        Ok(())
    })
    .await?;
    let mut c = state.pool().acquire().await?;
    Ok(Json(read_media(&mut c, media_id).await?))
}

/// `POST /api/media/{media_id}/xmp`: exports the sidecar now (tags,
/// people, rating, label, title, description, location).
pub async fn write_media_xmp(
    State(state): State<Arc<AppState>>,
    UrlPath(media_id): UrlPath<String>,
) -> ApiResult<Response> {
    let media_id = path_id(&media_id)?;
    let exists: Option<i64> = sqlx::query_scalar("SELECT id FROM media WHERE id = ?")
        .bind(media_id)
        .fetch_optional(&state.pool())
        .await?;
    if exists.is_none() {
        return Err(media_not_found());
    }
    with_session(&state, move |s, ctx| {
        export_media_sidecar(ctx, s, media_id).map_err(|e| match e {
            ExportError::Xmp(XmpError::Permission(m)) => ApiError::forbidden(m),
            ExportError::Xmp(e @ (XmpError::Value(_) | XmpError::Io(_))) => {
                ApiError::bad_request(e.to_string())
            }
            other => ApiError::internal(other),
        })
    })
    .await?;
    Ok(no_content())
}
