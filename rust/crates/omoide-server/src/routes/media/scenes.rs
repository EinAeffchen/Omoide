//! `app/api/media/scenes.py`: video scenes (list, WebVTT chapter track,
//! manual creation and deletion).

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path as UrlPath, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use omoide_media::video::extract_scene_frame_and_thumbnail;
use omoide_tasks::pipeline::{Followups, run_media_processing_and_chain};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};

use crate::body::Body;
use crate::error::{ApiError, ApiResult};
use crate::launch::{TaskLaunch, enqueue, skip_in_contract, spawn_job};
use crate::models::{
    FaceRow, PERSON_COLUMNS, PersonInScene, PersonRow, SCENE_COLUMNS, SceneRead, SceneRow,
    faces_where,
};
use crate::params::Checks;
use crate::routes::no_content;
use crate::state::AppState;

/// `urllib.parse.quote(s, safe="/")`.
const QUOTE: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'_')
    .remove(b'.')
    .remove(b'-')
    .remove(b'~')
    .remove(b'/');

/// `format_timestamp`: seconds as a WebVTT time, `HH:MM:SS.mmm`
/// (`timedelta` rounds to microseconds, the milliseconds are truncated).
pub fn format_timestamp(seconds: f64) -> String {
    // timedelta: whole seconds plus the rounded fraction (`modf`).
    let whole = seconds.trunc();
    let micros = whole as i64 * 1_000_000 + ((seconds - whole) * 1e6).round_ties_even() as i64;
    let total_ms = ((micros as f64 / 1e6) * 1000.0) as i64;
    let (hrs, rem) = (
        total_ms.div_euclid(3_600_000),
        total_ms.rem_euclid(3_600_000),
    );
    let (mins, rem) = (rem / 60_000, rem % 60_000);
    let (secs, ms) = (rem / 1000, rem % 1000);
    format!("{hrs:02}:{mins:02}:{secs:02}.{ms:03}")
}

async fn scenes_of(state: &AppState, media_id: i64) -> ApiResult<Vec<SceneRow>> {
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {SCENE_COLUMNS} FROM scene WHERE scene.media_id = ? ORDER BY scene.start_time"
    )))
    .bind(media_id)
    .fetch_all(&state.pool())
    .await?)
}

/// `GET /api/media/{media_id}/scenes.vtt`: one cue per scene pointing at
/// its thumbnail; an empty track without scenes (404 for HEAD).
pub async fn scenes_vtt(
    State(state): State<Arc<AppState>>,
    UrlPath(media_id): UrlPath<String>,
    method: Method,
) -> ApiResult<Response> {
    let mut checks = Checks::new();
    let media_id = checks.path_int("media_id", &media_id);
    checks.finish()?;
    let scenes = scenes_of(&state, media_id.unwrap_or_default()).await?;
    let text = if scenes.is_empty() {
        if method == Method::HEAD {
            return Err(ApiError::not_found("No scenes found for that media"));
        }
        "WEBVTT\n\n".to_string()
    } else {
        let mut lines = vec!["WEBVTT".to_string(), String::new()];
        for s in &scenes {
            let end = if s.end_time != 0.0 {
                s.end_time
            } else {
                s.start_time + 0.1
            };
            let thumb = s
                .thumbnail_path
                .as_deref()
                .filter(|t| !t.is_empty())
                .map(|t| utf8_percent_encode(t, QUOTE).to_string())
                .unwrap_or_default();
            lines.push(format!(
                "{} --> {}",
                format_timestamp(s.start_time),
                format_timestamp(end)
            ));
            lines.push(format!("/thumbnails/{thumb}"));
            lines.push(String::new());
        }
        lines.join("\n")
    };
    let mut response = text.into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/vtt; charset=utf-8"),
    );
    Ok(response)
}

/// `GET /api/media/{media_id}/scenes`: the scenes with the people whose
/// faces were seen during each.
pub async fn get_scenes(
    State(state): State<Arc<AppState>>,
    UrlPath(media_id): UrlPath<String>,
) -> ApiResult<Json<Vec<SceneRead>>> {
    let mut checks = Checks::new();
    let media_id = checks.path_int("media_id", &media_id);
    checks.finish()?;
    let media_id = media_id.unwrap_or_default();
    let scenes = scenes_of(&state, media_id).await?;
    let mut c = state.pool().acquire().await?;
    let faces: Vec<FaceRow> = faces_where(
        &mut c,
        "face.media_id = ? AND face.person_id IS NOT NULL AND face.timestamp IS NOT NULL",
        media_id,
    )
    .await?;

    // Persons with their profile face thumbnails.
    let mut persons: HashMap<i64, (PersonRow, Option<String>)> = HashMap::new();
    let ids: HashSet<i64> = faces.iter().filter_map(|f| f.person_id).collect();
    if !ids.is_empty() {
        let mut q = sqlx::QueryBuilder::<sqlx::Sqlite>::new(format!(
            "SELECT {PERSON_COLUMNS} FROM person WHERE person.id IN ("
        ));
        let mut list = q.separated(", ");
        for id in &ids {
            list.push_bind(*id);
        }
        q.push(")");
        let rows: Vec<PersonRow> = q.build_query_as().fetch_all(&mut *c).await?;
        for p in rows {
            let thumb: Option<String> = match p.profile_face_id {
                Some(fid) => sqlx::query_scalar::<_, Option<String>>(
                    "SELECT thumbnail_path FROM face WHERE id = ?",
                )
                .bind(fid)
                .fetch_optional(&mut *c)
                .await?
                .flatten(),
                None => None,
            };
            persons.insert(p.id, (p, thumb));
        }
    }

    Ok(Json(
        scenes
            .iter()
            .map(|scene| {
                let mut seen: HashSet<i64> = HashSet::new();
                let mut in_scene = Vec::new();
                for face in &faces {
                    let (Some(pid), Some(ts)) = (face.person_id, face.timestamp) else {
                        continue;
                    };
                    if seen.contains(&pid) || ts < scene.start_time || ts >= scene.end_time {
                        continue;
                    }
                    if let Some((p, thumb)) = persons.get(&pid) {
                        in_scene.push(PersonInScene {
                            id: p.id,
                            name: p.name.clone(),
                            profile_face_id: p.profile_face_id,
                            profile_thumbnail: thumb.clone(),
                        });
                        seen.insert(pid);
                    }
                }
                scene.read(in_scene)
            })
            .collect(),
    ))
}

/// `POST /api/media/{media_id}/scenes` (201): a scene from `start_time` to
/// `end_time` (default: the next scene's start or the video's end), its
/// thumbnail, and the media queued for processing again.
pub async fn create_scene(
    State(state): State<Arc<AppState>>,
    UrlPath(media_id): UrlPath<String>,
    headers: HeaderMap,
    bytes: Bytes,
) -> ApiResult<Response> {
    let mut checks = Checks::new();
    let media_id = checks.path_int("media_id", &media_id);
    let body = Body::parse(&headers, &bytes, &mut checks)?;
    let start_time = body.float(&mut checks, "start_time");
    let end_time = body.opt_float(&mut checks, "end_time");
    let description = body.opt_str(&mut checks, "description");
    checks.finish()?;
    let (media_id, start_time, end_time, description) = (
        media_id.unwrap_or_default(),
        start_time.unwrap_or_default(),
        end_time.flatten(),
        description.flatten(),
    );

    let pool = state.pool();
    let media: Option<(String, Option<f64>)> =
        sqlx::query_as("SELECT path, duration FROM media WHERE id = ?")
            .bind(media_id)
            .fetch_optional(&pool)
            .await?;
    let Some((path, duration)) = media else {
        return Err(ApiError::not_found("Media not found"));
    };
    let Some(duration) = duration.filter(|d| *d != 0.0) else {
        return Err(ApiError::bad_request("Not a video"));
    };
    let end_time = match end_time {
        Some(end) => end,
        None => sqlx::query_scalar::<_, f64>(
            "SELECT scene.start_time FROM scene WHERE scene.media_id = ? \
             AND scene.start_time > ? ORDER BY scene.start_time LIMIT 1",
        )
        .bind(media_id)
        .bind(start_time)
        .fetch_optional(&pool)
        .await?
        .unwrap_or(duration),
    };
    if start_time >= end_time {
        return Err(ApiError::bad_request(
            "start_time must be less than end_time",
        ));
    }
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let (task, created) = enqueue(
        &mut tx,
        TaskLaunch::new("process_media").with_arguments(serde_json::json!("with_followups")),
    )
    .await?;
    let scene_id: i64 = sqlx::query_scalar(
        "INSERT INTO scene (media_id, start_time, end_time, description) \
         VALUES (?, ?, ?, ?) RETURNING id",
    )
    .bind(media_id)
    .bind(start_time)
    .bind(end_time)
    .bind(&description)
    .fetch_one(&mut *tx)
    .await?;
    omoide_db::clip_index::invalidate(&mut tx, media_id, Some(scene_id)).await?;
    sqlx::query(
        "UPDATE media SET faces_extracted = 0, embeddings_created = 0, ran_auto_tagging = 0 \
         WHERE id = ?",
    )
    .bind(media_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    if created && !skip_in_contract(&state, &headers) {
        let registry = state.registry.clone();
        spawn_job(
            &state,
            pool.clone(),
            task.id,
            Box::new(move |s, ctx, task_id| {
                run_media_processing_and_chain(s, ctx, &registry, Followups::ported(), task_id)
            }),
        );
    }
    let settings = state.settings();
    let ffmpeg = state.ffmpeg();
    let thumb_dir = settings.general.thumb_dir();
    let folder_size = u64::try_from(settings.general.thumb_dir_folder_size).unwrap_or(1000);
    let video = PathBuf::from(&path);
    let thumbnail_path = tokio::task::spawn_blocking(move || {
        extract_scene_frame_and_thumbnail(
            ffmpeg.as_deref(),
            &thumb_dir,
            folder_size,
            media_id,
            &video,
            start_time,
        )
    })
    .await
    .map_err(ApiError::internal)?;
    if let Some(thumb) = &thumbnail_path {
        sqlx::query("UPDATE scene SET thumbnail_path = ? WHERE id = ?")
            .bind(thumb)
            .bind(scene_id)
            .execute(&pool)
            .await?;
    }

    let scene = SceneRead {
        id: scene_id,
        start_time,
        end_time,
        thumbnail_path,
        description,
        persons: Vec::new(),
    };
    Ok((StatusCode::CREATED, Json(scene)).into_response())
}

/// `DELETE /api/media/{media_id}/scenes/{scene_id}` (204).
pub async fn delete_scene(
    State(state): State<Arc<AppState>>,
    UrlPath((media_id, scene_id)): UrlPath<(String, String)>,
) -> ApiResult<Response> {
    let mut checks = Checks::new();
    let media_id = checks.path_int("media_id", &media_id);
    let scene_id = checks.path_int("scene_id", &scene_id);
    checks.finish()?;
    let (media_id, scene_id) = (media_id.unwrap_or_default(), scene_id.unwrap_or_default());
    let pool = state.pool();
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let deleted = sqlx::query("DELETE FROM scene WHERE id = ? AND media_id = ?")
        .bind(scene_id)
        .bind(media_id)
        .execute(&mut *tx)
        .await?;
    if deleted.rows_affected() == 0 {
        return Err(ApiError::not_found("Scene not found"));
    }
    omoide_db::clip_index::invalidate(&mut tx, media_id, Some(scene_id)).await?;
    sqlx::query("UPDATE media SET embeddings_created=0, ran_auto_tagging=0 WHERE id=?")
        .bind(media_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(no_content())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vtt_times_like_python() {
        assert_eq!(format_timestamp(12.3456), "00:00:12.345");
        assert_eq!(format_timestamp(0.0), "00:00:00.000");
        assert_eq!(format_timestamp(3725.1), "01:02:05.100");
        assert_eq!(format_timestamp(0.1), "00:00:00.100");
        assert_eq!(format_timestamp(1.0005), "00:00:01.000");
        assert_eq!(format_timestamp(2.9999995), "00:00:02.999");
        assert_eq!(
            utf8_percent_encode("scenes/1/a b#ä.jpg", QUOTE).to_string(),
            "scenes/1/a%20b%23%C3%A4.jpg"
        );
    }
}
