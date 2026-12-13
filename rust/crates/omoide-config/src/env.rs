//! The process environment the settings depend on (`app/config/profiles.py`).
//!
//! Everything is captured once into a [`RuntimeEnv`] so that tests (and the
//! parity tools) can point the config dir at a throwaway directory instead of
//! the real `%APPDATA%\omoide`, which holds the user's `bootstrap.yaml`.

use crate::pypath;
use std::path::{Path, PathBuf};

/// Prefix of the generic `OMOIDE_<SECTION>__<KEY>` overrides.
pub const ENV_PREFIX: &str = "OMOIDE_";

#[derive(Debug, Clone, PartialEq)]
pub struct RuntimeEnv {
    /// `<OS config base>/omoide`: bootstrap.yaml, default profile, desktop models.
    pub config_dir: PathBuf,
    /// `IS_DOCKER` (set by the Docker image).
    pub is_docker: bool,
    /// Packaged desktop build (Python: PyInstaller's `sys.frozen`). Selects
    /// Chinese Whispers instead of HDBSCAN for clustering, among others.
    pub is_binary: bool,
    /// A disposable startup recovery session with writes and scans disabled.
    pub temporary_profile: bool,
    /// `general.static_dir` when config.yaml does not set one.
    pub default_static_dir: PathBuf,
    /// `OMOIDE_*` variables in process order (names uppercased on Windows,
    /// where Python's `os.environ` does the same).
    pub overrides: Vec<(String, String)>,
}

impl RuntimeEnv {
    /// Reads the real process environment. `is_binary` is decided by the
    /// executable: the desktop shell passes `true`, the server `false`.
    pub fn from_process(is_binary: bool) -> RuntimeEnv {
        let is_docker = env_flag("IS_DOCKER");
        let default_static_dir = if is_binary {
            // PyInstaller: <bundle>/dist. The desktop build ships the web bundle
            // next to the executable.
            std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(|p| p.join("dist")))
                .unwrap_or_else(|| PathBuf::from("dist"))
        } else if is_docker {
            PathBuf::from("/app/static")
        } else {
            Path::new("dist").join("assets")
        };
        let overrides = std::env::vars_os()
            .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
            .map(|(k, v)| (if cfg!(windows) { k.to_uppercase() } else { k }, v))
            .filter(|(k, _)| k.starts_with(ENV_PREFIX))
            .collect();
        RuntimeEnv {
            config_dir: os_app_config_dir(),
            is_docker,
            is_binary,
            temporary_profile: false,
            default_static_dir,
            overrides,
        }
    }

    /// An environment rooted at `config_dir`, with no overrides (tests, tools).
    pub fn isolated(config_dir: impl Into<PathBuf>) -> RuntimeEnv {
        RuntimeEnv {
            config_dir: config_dir.into(),
            is_docker: false,
            is_binary: false,
            temporary_profile: false,
            default_static_dir: Path::new("dist").join("assets"),
            overrides: Vec::new(),
        }
    }

    pub fn bootstrap_file(&self) -> PathBuf {
        self.config_dir.join("bootstrap.yaml")
    }
}

/// `_env_flag`: `1 true yes on` (trimmed, any case).
pub fn env_flag(name: &str) -> bool {
    std::env::var(name).is_ok_and(|v| {
        matches!(
            v.trim().to_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

fn non_empty_env(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// `get_os_app_config_dir()` without the `mkdir` (done by the callers that write):
/// Windows `%APPDATA%\omoide`, macOS `$XDG_CONFIG_HOME` or
/// `~/Library/Application Support`, else `$XDG_CONFIG_HOME` or `~/.config`.
pub fn os_app_config_dir() -> PathBuf {
    let home = || pypath::home_dir().unwrap_or_default();
    let base = if cfg!(windows) {
        non_empty_env("APPDATA").unwrap_or_else(|| home().join("AppData").join("Roaming"))
    } else if cfg!(target_os = "macos") {
        non_empty_env("XDG_CONFIG_HOME")
            .unwrap_or_else(|| home().join("Library").join("Application Support"))
    } else {
        non_empty_env("XDG_CONFIG_HOME").unwrap_or_else(|| home().join(".config"))
    };
    base.join("omoide")
}
