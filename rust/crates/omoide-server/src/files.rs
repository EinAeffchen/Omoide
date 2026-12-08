//! `main.py`'s file routes: `/thumbnails/{path}`, `/originals/{path}`, the
//! `/static` mount and the SPA fallback with `window.runtimeConfig`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use omoide_config::pypath::{is_within, resolve_path_safe};
use omoide_media::decode::{exif_transpose, is_raw_path, open_image, pillow_convert_rgb};
use tower::ServiceExt;
use tower_http::services::{ServeDir, ServeFile};

use crate::error::{ApiError, ApiResult, internal_server_error, method_not_allowed};
use crate::state::AppState;

/// `mimetypes.guess_type(path)` or `application/octet-stream`.
pub fn guess_mime(path: &Path) -> String {
    mime_guess::from_path(path)
        .first_raw()
        .unwrap_or("application/octet-stream")
        .to_string()
}

/// Starlette's `FileResponse(path, media_type=…)` with `Accept-Ranges`:
/// ranges, conditional requests and HEAD are handled by `ServeFile`.
pub async fn serve_file(headers: &HeaderMap, path: &Path, mime: &str) -> Response {
    let mime = mime
        .parse()
        .unwrap_or(mime_guess::mime::APPLICATION_OCTET_STREAM);
    let mut req = axum::http::Request::new(Body::empty());
    *req.headers_mut() = headers.clone();
    match ServeFile::new_with_mime(path, &mime).oneshot(req).await {
        Ok(r) => {
            let mut r = r.map(Body::new);
            r.headers_mut()
                .insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
            r
        }
        Err(e) => ApiError::internal(e).into_response(),
    }
}

fn file_not_found() -> ApiError {
    ApiError::not_found("File not found")
}

/// `GET /thumbnails/{file_path:path}`: files under `thumb_dir` only.
pub async fn thumbnail(
    State(state): State<Arc<AppState>>,
    file_path: Option<axum::extract::Path<String>>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let file_path = file_path.map(|p| p.0).unwrap_or_default();
    let base = state.settings().general.thumb_dir();
    let full = resolve_path_safe(&base.join(&file_path));
    if !is_within(&full, &resolve_path_safe(&base)) || !full.is_file() {
        return Err(file_not_found());
    }
    Ok(serve_file(&headers, &full, &guess_mime(&full)).await)
}

fn is_heif(path: &Path) -> bool {
    path.extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .is_some_and(|e| e == "heic" || e == "heif")
}

/// `_to_jpeg`: decoded, EXIF-transposed, RGB, JPEG quality 92 (Pillow's
/// defaults otherwise: 4:2:0, baseline).
fn to_jpeg(path: &Path) -> Result<Vec<u8>, String> {
    let opened = open_image(path).map_err(|e| e.py_str())?;
    let img = opened.decode().map_err(|e| e.py_str())?;
    let rgb = pillow_convert_rgb(&exif_transpose(img, opened.orientation()));
    let mut c = turbojpeg::Compressor::new().map_err(|e| e.to_string())?;
    c.set_quality(92).map_err(|e| e.to_string())?;
    c.set_subsamp(turbojpeg::Subsamp::Sub2x2)
        .map_err(|e| e.to_string())?;
    c.compress_to_vec(turbojpeg::Image {
        pixels: rgb.as_raw().as_slice(),
        width: rgb.width() as usize,
        pitch: rgb.width() as usize * 3,
        height: rgb.height() as usize,
        format: turbojpeg::PixelFormat::RGB,
    })
    .map_err(|e| e.to_string())
}

/// `GET /originals/{file_path:path}`: the path as given (absolute, or below
/// `/`) and below each media dir; a match outside the media dirs must be a
/// known media path. HEIF and RAW are converted to JPEG on the fly.
pub async fn original(
    State(state): State<Arc<AppState>>,
    file_path: Option<axum::extract::Path<String>>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let requested = PathBuf::from(file_path.map(|p| p.0).unwrap_or_default());
    let media_dirs: Vec<PathBuf> = state
        .settings()
        .general
        .resolved_media_dirs()
        .into_iter()
        .map(|(base, _)| base)
        .collect();
    let mut candidates = vec![if requested.is_absolute() {
        requested.clone()
    } else {
        Path::new("/").join(&requested)
    }];
    candidates.extend(media_dirs.iter().map(|d| d.join(&requested)));

    let mut seen = HashSet::new();
    let mut target = None;
    for candidate in candidates {
        let normalized = resolve_path_safe(&candidate);
        if !seen.insert(normalized.clone()) {
            continue;
        }
        if !media_dirs.iter().any(|d| is_within(&normalized, d)) {
            // A person-media move can relocate an item outside the scan
            // roots: allow only paths already recorded in the library.
            let path = normalized.to_string_lossy().into_owned();
            let known: Option<i64> = sqlx::query_scalar("SELECT id FROM media WHERE path = ?")
                .bind(path)
                .fetch_optional(&state.pool())
                .await?;
            if known.is_none() {
                continue;
            }
        }
        if normalized.is_file() {
            target = Some(normalized);
            break;
        }
    }
    let Some(target) = target else {
        return Err(file_not_found());
    };

    if is_heif(&target) || is_raw_path(&target) {
        let path = target.clone();
        let jpeg = tokio::task::spawn_blocking(move || to_jpeg(&path))
            .await
            .map_err(ApiError::internal)?
            .map_err(ApiError::Internal)?;
        return Ok(([(header::CONTENT_TYPE, "image/jpeg")], jpeg).into_response());
    }
    Ok(serve_file(&headers, &target, &guess_mime(&target)).await)
}

/// The `/static` mount (`StaticFiles(directory=static_dir, html=True)`):
/// directories serve their `index.html`; misses are `{"detail":"Not Found"}`.
pub async fn static_files(State(state): State<Arc<AppState>>, req: Request<Body>) -> Response {
    if !matches!(*req.method(), Method::GET | Method::HEAD) {
        let mut r = (StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed").into_response();
        r.headers_mut()
            .insert(header::ALLOW, HeaderValue::from_static("GET, HEAD"));
        return r;
    }
    let service = ServeDir::new(&state.static_dir).append_index_html_on_directories(true);
    match service.oneshot(req).await {
        Ok(r) if r.status() == StatusCode::NOT_FOUND => {
            ApiError::not_found("Not Found").into_response()
        }
        Ok(r) => r.map(Body::new),
        Err(_) => internal_server_error(),
    }
}

/// `json.dumps` of a flat string map (`", "`/`": "` separators, ASCII).
fn py_json_dumps(pairs: &[(&str, String)]) -> String {
    let quote = |s: &str| {
        let mut out = String::from("\"");
        for c in s.chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                c if (c as u32) < 0x20 || (c as u32) > 0x7e => {
                    let mut buf = [0u16; 2];
                    for unit in c.encode_utf16(&mut buf) {
                        out.push_str(&format!("\\u{unit:04x}"));
                    }
                }
                c => out.push(c),
            }
        }
        out.push('"');
        out
    };
    let body: Vec<String> = pairs
        .iter()
        .map(|(k, v)| format!("{}: {}", quote(k), quote(v)))
        .collect();
    format!("{{{}}}", body.join(", "))
}

/// `window.runtimeConfig` (PLAN §8.4).
pub fn runtime_config_script(state: &AppState) -> String {
    let s = state.settings();
    let b = |v: bool| if v { "true" } else { "false" }.to_string();
    let config = [
        ("VITE_API_PRESENTATION_MODE", b(s.general.presentation_mode)),
        ("VITE_API_ENABLE_PEOPLE", b(s.general.enable_people)),
        ("VITE_API_MEME_MODE", b(s.general.meme_mode)),
        ("VIDEO_CONVERT_ON_THE_FLY", b(s.video.convert_on_the_fly)),
        ("VITE_API_EVENTS_ENABLED", b(s.events.events_enabled)),
        (
            "PERSON_RELATIONSHIP_MAX_NODES",
            s.general.person_relationship_max_nodes.to_string(),
        ),
        ("APP_VERSION", state.version.clone()),
    ];
    format!(
        "<script>window.runtimeConfig = {};</script>",
        py_json_dumps(&config)
    )
}

/// The router's fallback: Starlette tries `/{full_path:path}` (GET only)
/// last, so every unmatched GET gets the SPA, including API paths with the
/// wrong trailing slash, and every other method a JSON 405.
pub async fn fallback(State(state): State<Arc<AppState>>, req: Request<Body>) -> Response {
    if !matches!(*req.method(), Method::GET | Method::HEAD) {
        let mut r = method_not_allowed();
        r.headers_mut()
            .insert(header::ALLOW, HeaderValue::from_static("GET"));
        return r;
    }
    let index = state.settings().general.static_dir.join("index.html");
    // F139: read as UTF-8 (Python uses the locale encoding); text mode's
    // universal newlines turn CRLF and CR into LF
    let Ok(html) = tokio::fs::read_to_string(&index).await else {
        let mut r = (StatusCode::NOT_FOUND, "Frontend not found").into_response();
        r.headers_mut().remove(header::CONTENT_TYPE);
        return r;
    };
    let html = html.replace("\r\n", "\n").replace('\r', "\n");
    let script = runtime_config_script(&state);
    let html = html.replacen("</head>", &format!("{script}</head>"), 1);
    let mut r = Html(html).into_response();
    r.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-cache, max-age=0, must-revalidate"),
    );
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_dumps_like_python() {
        let s = py_json_dumps(&[("A", "true".into()), ("V", "0.7.7-é\"".into())]);
        assert_eq!(s, r#"{"A": "true", "V": "0.7.7-\u00e9\""}"#);
    }
}
