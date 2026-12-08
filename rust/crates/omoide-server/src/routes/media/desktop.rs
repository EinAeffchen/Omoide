//! `app/api/media/desktop.py`: revealing or opening media on the machine
//! running Omoide (desktop app or a local browser session).

use std::collections::HashSet;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use axum::Extension;
use axum::extract::connect_info::ConnectInfo;
use axum::extract::{Path as UrlPath, State};
use axum::http::StatusCode;
use axum::response::Response;
use omoide_config::pypath::{is_within, resolve_path_safe};

use crate::error::{ApiError, ApiResult};
use crate::params::Checks;
use crate::routes::no_content;
use crate::state::AppState;

pub type Client = Option<Extension<ConnectInfo<SocketAddr>>>;

/// `is_local_request`: the client is `127.0.0.1` or `::1`.
pub fn is_local_request(client: &Client) -> bool {
    client.as_ref().is_some_and(|Extension(ConnectInfo(addr))| {
        let ip = addr.ip();
        ip == std::net::IpAddr::from([127, 0, 0, 1]) || ip == std::net::Ipv6Addr::LOCALHOST
    })
}

/// `_resolve_media_parent`: `(folder, file)` of a stored media path inside
/// the media directories (`file` only when it exists as a file).
pub fn resolve_media_parent(
    path_value: &str,
    media_dirs: &[PathBuf],
) -> (Option<PathBuf>, Option<PathBuf>) {
    let raw = Path::new(path_value);
    let mut candidates = vec![if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        Path::new("/").join(raw)
    }];
    candidates.extend(media_dirs.iter().map(|d| d.join(raw)));
    let mut seen: HashSet<PathBuf> = HashSet::new();
    for candidate in candidates {
        let normalized = resolve_path_safe(&candidate);
        if !seen.insert(normalized.clone()) {
            continue;
        }
        if !media_dirs.is_empty() && !media_dirs.iter().any(|d| is_within(&normalized, d)) {
            continue;
        }
        if normalized.exists() {
            if normalized.is_dir() {
                return (Some(normalized), None);
            }
            let parent = normalized.parent().map(Path::to_path_buf);
            return (parent, Some(normalized));
        }
        if let Some(parent) = normalized.parent().filter(|p| p.exists()) {
            return (Some(parent.to_path_buf()), None);
        }
    }
    (None, None)
}

fn media_dirs(state: &AppState) -> Vec<PathBuf> {
    state
        .settings()
        .general
        .resolved_media_dirs()
        .into_iter()
        .map(|(d, _)| d)
        .collect()
}

async fn media_path(state: &AppState, raw_id: &str) -> ApiResult<String> {
    let mut checks = Checks::new();
    let id = checks.path_int("media_id", raw_id);
    checks.finish()?;
    let path: Option<String> = sqlx::query_scalar("SELECT path FROM media WHERE id = ?")
        .bind(id.unwrap_or_default())
        .fetch_optional(&state.pool())
        .await?;
    path.ok_or_else(|| ApiError::not_found("Media not found"))
}

/// `POST /api/media/{media_id}/open-tinge` (204): opens the file in the
/// configured Tinge editor.
pub async fn open_in_tinge(
    State(state): State<Arc<AppState>>,
    UrlPath(media_id): UrlPath<String>,
    client: Client,
) -> ApiResult<Response> {
    let settings = state.settings();
    let general = &settings.general;
    if general.tinge_executable.is_empty() {
        return Err(ApiError::not_found("Tinge is not configured"));
    }
    if general.is_docker || !is_local_request(&client) {
        return Err(ApiError::forbidden(
            "Tinge can only be launched from a local session",
        ));
    }
    let path = media_path(&state, &media_id).await?;
    let (_, file) = resolve_media_parent(&path, &media_dirs(&state));
    let Some(file) = file.filter(|f| f.is_file()) else {
        return Err(ApiError::not_found("Media file not found"));
    };
    // An argument list keeps spaces and shell metacharacters literal.
    Command::new(&general.tinge_executable)
        .arg(&file)
        .spawn()
        .map_err(|e| ApiError::bad_request(format!("Could not launch Tinge: {e}")))?;
    Ok(no_content())
}

/// The OS file browser at `parent`, with `file` selected when given.
fn open_in_file_browser(parent: &Path, file: Option<&Path>) -> std::io::Result<()> {
    if cfg!(windows) {
        let explorer = std::env::var_os("WINDIR")
            .map(|w| PathBuf::from(w).join("explorer.exe"))
            .unwrap_or_else(|| PathBuf::from("explorer.exe"));
        match file.filter(|f| f.exists()) {
            // `/select,` must be glued to the path for Explorer.
            Some(f) => {
                let mut arg = std::ffi::OsString::from("/select,");
                arg.push(f.as_os_str());
                Command::new(explorer).arg(arg).spawn()?;
            }
            None => {
                Command::new(explorer).arg(parent).spawn()?;
            }
        }
        return Ok(());
    }
    if cfg!(target_os = "macos") {
        match file.filter(|f| f.exists()) {
            Some(f) => Command::new("open").arg("-R").arg(f).spawn()?,
            None => Command::new("open").arg(parent).spawn()?,
        };
        return Ok(());
    }
    Command::new("xdg-open").arg(parent).spawn()?;
    Ok(())
}

/// `POST /api/media/{media_id}/open-folder` (204).
pub async fn open_media_folder(
    State(state): State<Arc<AppState>>,
    UrlPath(media_id): UrlPath<String>,
    client: Client,
) -> ApiResult<Response> {
    let general = state.settings().general.clone();
    if general.is_docker {
        return Err(ApiError::bad_request(
            "Opening folders not supported in Docker",
        ));
    }
    let local = is_local_request(&client);
    if !general.is_binary && !local {
        return Err(ApiError::bad_request(
            "Opening folders only allowed in the desktop app or from a local session",
        ));
    }
    let path = media_path(&state, &media_id).await?;
    let (mut parent, mut file) = resolve_media_parent(&path, &media_dirs(&state));
    if !parent.as_ref().is_some_and(|p| p.exists()) {
        if local {
            let candidate = resolve_path_safe(Path::new(&path));
            if candidate.exists() {
                if candidate.is_dir() {
                    (parent, file) = (Some(candidate), None);
                } else {
                    parent = candidate.parent().map(Path::to_path_buf);
                    file = Some(candidate);
                }
            } else if let Some(p) = candidate.parent().filter(|p| p.exists()) {
                (parent, file) = (Some(p.to_path_buf()), None);
            }
        }
        if !parent.as_ref().is_some_and(|p| p.exists()) {
            return Err(ApiError::not_found("Media directory not found"));
        }
    }
    let parent = parent.unwrap_or_default();
    open_in_file_browser(&parent, file.as_deref()).map_err(|e| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Failed to open folder: {e}"),
        )
    })?;
    Ok(no_content())
}

/// `POST /api/media/{media_id}/open-file` (204): the default application.
pub async fn open_media_file(
    State(state): State<Arc<AppState>>,
    UrlPath(media_id): UrlPath<String>,
    client: Client,
) -> ApiResult<Response> {
    let general = state.settings().general.clone();
    if general.is_docker {
        return Err(ApiError::bad_request(
            "Opening files not supported in Docker",
        ));
    }
    let local = is_local_request(&client);
    if !general.is_binary && !local {
        return Err(ApiError::bad_request(
            "Opening files only allowed in the desktop app or from a local session",
        ));
    }
    let path = media_path(&state, &media_id).await?;
    let (_, mut file) = resolve_media_parent(&path, &media_dirs(&state));
    if file.is_none() && local {
        file = Some(resolve_path_safe(Path::new(&path))).filter(|c| c.is_file());
    }
    let Some(file) = file else {
        return Err(ApiError::not_found("Media file not found"));
    };
    let opened = if cfg!(windows) {
        // `os.startfile`: the file's default application.
        Command::new("explorer.exe").arg(&file).spawn().map(drop)
    } else if cfg!(target_os = "macos") {
        Command::new("open").arg(&file).spawn().map(drop)
    } else {
        Command::new("xdg-open").arg(&file).spawn().map(drop)
    };
    opened.map_err(|e| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Failed to open file: {e}"),
        )
    })?;
    Ok(no_content())
}
