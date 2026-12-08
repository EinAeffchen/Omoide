//! `app/api/media/playback.py`: the kept browser-playable copy and the
//! on-the-fly conversion stream.

use std::io::Read;
use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, header};
use axum::response::{IntoResponse, Response};
use omoide_media::conversion::{existing_converted_copy, stream_converted};

use crate::error::{ApiError, ApiResult};
use crate::files::serve_file;
use crate::params::{Checks, QueryMap};
use crate::state::AppState;

/// `proc.stdout.read(256 * 1024)`.
const CHUNK: usize = 256 * 1024;

/// `GET /api/media/{media_id}/converted`.
pub async fn converted(
    State(state): State<Arc<AppState>>,
    Path(media_id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let mut checks = Checks::new();
    let media_id = checks.path_int("media_id", &media_id);
    checks.finish()?;
    let media_id = media_id.unwrap_or_default();
    let omoide_dir = state.settings().general.omoide_dir();
    let Some(copy) = existing_converted_copy(&omoide_dir, media_id) else {
        return Err(ApiError::not_found(
            "No converted copy exists for this media",
        ));
    };
    Ok(serve_file(&headers, &copy, "video/mp4").await)
}

/// `GET /api/media/{media_id}/stream?start=`: a fragmented MP4 converted
/// from `start`; dropping the response (client gone or seeking) kills
/// ffmpeg.
pub async fn stream(
    State(state): State<Arc<AppState>>,
    Path(media_id): Path<String>,
    RawQuery(query): RawQuery,
) -> ApiResult<Response> {
    let q = QueryMap::parse(query.as_deref());
    let mut checks = Checks::new();
    let media_id = checks.path_int("media_id", &media_id);
    let start = checks.query_float(&q, "start");
    if let Some(start) = start {
        checks.float_ge(&q, "start", start, 0.0, "0");
    }
    checks.finish()?;
    let (media_id, start) = (media_id.unwrap_or_default(), start.unwrap_or(0.0));

    let row: Option<(String, Option<f64>)> =
        sqlx::query_as("SELECT path, duration FROM media WHERE id = ?")
            .bind(media_id)
            .fetch_optional(&state.pool())
            .await?;
    let Some((path, Some(_))) = row else {
        return Err(ApiError::not_found("Video not found"));
    };
    let source = PathBuf::from(path);
    if !source.is_file() {
        return Err(ApiError::not_found("Video file not found"));
    }
    let ffmpeg = state.ffmpeg();
    let mut child =
        stream_converted(ffmpeg.as_deref(), &source, start).map_err(ApiError::internal)?;

    let (tx, rx) = tokio::sync::mpsc::channel::<std::io::Result<Vec<u8>>>(2);
    tokio::task::spawn_blocking(move || {
        loop {
            let mut buf = vec![0u8; CHUNK];
            match child.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    buf.truncate(n);
                    if tx.blocking_send(Ok(buf)).is_err() {
                        break; // the response was dropped
                    }
                }
                Err(e) => {
                    let _ = tx.blocking_send(Err(e));
                    break;
                }
            }
        }
        // dropping `child` kills ffmpeg
    });
    let body = Body::from_stream(tokio_stream(rx));
    Ok(([(header::CONTENT_TYPE, "video/mp4")], body).into_response())
}

fn tokio_stream(
    mut rx: tokio::sync::mpsc::Receiver<std::io::Result<Vec<u8>>>,
) -> impl futures_util::Stream<Item = std::io::Result<Vec<u8>>> {
    futures_util::stream::poll_fn(move |cx| rx.poll_recv(cx))
}
