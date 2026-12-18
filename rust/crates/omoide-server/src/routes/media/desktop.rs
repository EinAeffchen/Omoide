//! `app/api/media/desktop.py`: revealing or opening media on the machine
//! running Omoide (desktop app or a local browser session).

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
    // For relative records, search every configured root before falling back
    // to an existing directory. Two libraries may have the same folder tree.
    let candidates = if raw.is_absolute() {
        vec![raw.to_path_buf()]
    } else {
        media_dirs.iter().map(|d| d.join(raw)).collect()
    };
    let mut fallback = None;
    for candidate in candidates {
        let normalized = resolve_path_safe(&candidate);
        if !media_dirs.is_empty() && !media_dirs.iter().any(|d| is_within(&normalized, d)) {
            continue;
        }
        if normalized.is_file() {
            return (normalized.parent().map(Path::to_path_buf), Some(normalized));
        }
        if fallback.is_none() {
            let folder = if normalized.is_dir() {
                Some(normalized.as_path())
            } else {
                normalized.parent()
            };
            fallback = folder
                .filter(|p| {
                    p.is_dir()
                        && (media_dirs.is_empty() || media_dirs.iter().any(|d| is_within(p, d)))
                })
                .map(Path::to_path_buf);
        }
    }
    (fallback, None)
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

fn explorer_command(explorer: &Path, parent: &Path, file: Option<&Path>) -> Command {
    let mut cmd = Command::new(explorer);
    // Keep the switch outside the quotes Rust adds for paths with spaces.
    if let Some(file) = file.filter(|f| f.is_file()) {
        cmd.arg("/select,").arg(file);
    } else {
        cmd.arg(parent);
    }
    cmd
}

/// The OS file browser at `parent`, with `file` selected when given.
fn open_in_file_browser(parent: &Path, file: Option<&Path>) -> std::io::Result<()> {
    if cfg!(windows) {
        let explorer = std::env::var_os("WINDIR")
            .map(|w| PathBuf::from(w).join("explorer.exe"))
            .unwrap_or_else(|| PathBuf::from("explorer.exe"));
        explorer_command(&explorer, parent, file).spawn()?;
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
    // Local absolute records may predate a change to the configured roots.
    // Never guess a relative record's location from the server working directory.
    if parent.is_none() && local && Path::new(&path).is_absolute() {
        (parent, file) = resolve_media_parent(&path, &[]);
    }
    let parent = parent.ok_or_else(|| ApiError::not_found("Media directory not found"))?;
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
    if file.is_none() && local && Path::new(&path).is_absolute() {
        file = Some(resolve_path_safe(Path::new(&path))).filter(|c| c.is_file());
    }
    let Some(file) = file else {
        return Err(ApiError::not_found("Media file not found"));
    };
    opener::open(&file).map_err(|e| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Failed to open file: {e}"),
        )
    })?;
    Ok(no_content())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_file_wins_over_an_earlier_existing_parent() {
        let root = tempfile::tempdir().unwrap();
        let dirs = ["one", "two"].map(|d| resolve_path_safe(&root.path().join(d)));
        for dir in &dirs {
            std::fs::create_dir_all(dir.join("Shared album")).unwrap();
        }
        let relative = "Shared album/夏, 2026.jpg";
        let file = dirs[1].join(relative);
        std::fs::write(&file, b"").unwrap();
        let parent = file.parent().unwrap();
        for path in [relative, file.to_str().unwrap()] {
            let (folder, selected) = resolve_media_parent(path, &dirs);
            assert_eq!(folder.as_deref(), Some(parent));
            assert_eq!(selected.as_ref(), Some(&file));
        }
        let cmd = explorer_command(Path::new("explorer.exe"), parent, Some(&file));
        assert_eq!(
            cmd.get_args().collect::<Vec<_>>(),
            [std::ffi::OsStr::new("/select,"), file.as_os_str()]
        );
        assert_eq!(
            resolve_media_parent("Shared album/missing.jpg", &dirs),
            (Some(dirs[0].join("Shared album")), None)
        );
        assert_eq!(resolve_media_parent("../other.jpg", &dirs), (None, None));
    }
}
