//! Loading and saving `config.yaml` (`app/config/__init__.py`).
//!
//! Priority: `OMOIDE_*` environment overrides > `config.yaml` > defaults.
//! A missing file is seeded with profile defaults. Deployment values are
//! applied to the running settings on every load.
//!
//! Deliberate difference: Python's very first `load_settings()` takes
//! `general.data_dir` from config.yaml when present (only reloads re-anchor it
//! to the active profile). Rust always anchors it, because a stale `data_dir`
//! copied from another profile would silently open that profile's database.
//! Python never writes `data_dir`, so only hand-edited/very old files differ.

use crate::env::RuntimeEnv;
use crate::overrides::{apply_env_overrides, override_path};
use crate::profiles::user_data_path;
use crate::schema::{AppSettings, FaceRecognitionSettings, MediaDirectory};
use serde_norway::{Mapping, Value};
use std::path::{Path, PathBuf};

pub const CONFIG_FILE: &str = "config.yaml";

/// Keys of `general` never written to config.yaml (`_sanitize_for_save`; the
/// computed ones are not part of the Rust struct at all).
const UNSAVED_GENERAL_KEYS: [&str; 4] = ["data_dir", "static_dir", "is_binary", "is_docker"];

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("Selected profile is unavailable at {}: {source}", path.display())]
    ProfileUnavailable {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("{path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("{path}: invalid YAML: {message}")]
    Yaml { path: PathBuf, message: String },
    #[error("invalid settings: {0}")]
    Invalid(String),
}

pub(crate) fn io_err(path: &Path) -> impl FnOnce(std::io::Error) -> ConfigError + '_ {
    move |source| ConfigError::Io {
        path: path.to_path_buf(),
        source,
    }
}

impl AppSettings {
    /// Validates a raw config tree (config.yaml contents after env overrides).
    pub fn from_yaml_value(value: Value) -> Result<AppSettings, ConfigError> {
        serde_norway::from_value(value).map_err(|e| ConfigError::Invalid(e.to_string()))
    }

    /// Validates a JSON payload (`POST /api/config`).
    pub fn from_json_value(value: serde_json::Value) -> Result<AppSettings, ConfigError> {
        serde_json::from_value(value).map_err(|e| ConfigError::Invalid(e.to_string()))
    }

    /// The pydantic `model_post_init` / `load_settings` runtime adjustments:
    /// runtime flags from the environment, `data_dir` anchored to the active
    /// profile, presentation mode only in Docker, Docker's fixed media dir.
    pub fn finalize(&mut self, env: &RuntimeEnv, data_dir: &Path) {
        let g = &mut self.general;
        g.is_binary = env.is_binary;
        g.is_docker = env.is_docker;
        g.data_dir = data_dir.to_path_buf();
        g.config_dir = env.config_dir.clone();
        if g.static_dir.as_os_str().is_empty() {
            g.static_dir = env.default_static_dir.clone();
        }
        if env.is_docker {
            g.media_dirs = vec![MediaDirectory {
                path: PathBuf::from("/app/media"),
                read_only: false,
            }];
        } else {
            g.presentation_mode = env.temporary_profile;
        }
        if env.temporary_profile {
            g.media_dirs.clear();
            self.scan.auto_scan = false;
            self.processors.image_embedding_processor_active = false;
            self.tagging.auto_tagging = false;
        }
    }

    /// The config.yaml tree (`_sanitize_for_save`), keys in model order.
    pub fn to_saved_value(&self) -> Mapping {
        let mut value = match serde_norway::to_value(self) {
            Ok(Value::Mapping(m)) => m,
            other => unreachable!("settings serialize to a mapping, got {other:?}"),
        };
        if let Some(Value::Mapping(general)) = value.get_mut("general") {
            for key in UNSAVED_GENERAL_KEYS {
                general.shift_remove(key);
            }
        }
        value
    }

    /// The config.yaml text, as `save_settings` writes it.
    pub fn to_saved_yaml(&self) -> String {
        serde_norway::to_string(&self.to_saved_value()).expect("settings serialize to YAML")
    }

    /// `GET /api/config` body: every field plus the computed `general` paths.
    pub fn to_api_json(&self) -> serde_json::Value {
        let mut value = serde_json::to_value(self).expect("settings serialize to JSON");
        let g = &self.general;
        if let Some(general) = value
            .get_mut("general")
            .and_then(serde_json::Value::as_object_mut)
        {
            let path = |p: PathBuf| serde_json::Value::String(p.to_string_lossy().into_owned());
            general.insert("database_dir".into(), path(g.database_dir()));
            general.insert("omoide_dir".into(), path(g.omoide_dir()));
            general.insert("thumb_dir".into(), path(g.thumb_dir()));
            general.insert("models_dir".into(), path(g.models_dir()));
            general.insert("database_url".into(), g.database_url().into());
        }
        value
    }

    /// Creates the profile directories and, outside Docker, moves models from
    /// the legacy per-profile `<data>/.omoide/models` into the shared cache.
    pub fn ensure_dirs(&self) -> Result<(), ConfigError> {
        let g = &self.general;
        for dir in [
            g.database_dir(),
            g.omoide_dir(),
            g.thumb_dir(),
            g.models_dir(),
        ] {
            std::fs::create_dir_all(&dir).map_err(io_err(&dir))?;
        }
        if !g.is_docker {
            migrate_legacy_models(&g.omoide_dir().join("models"), &g.models_dir());
        }
        Ok(())
    }
}

fn migrate_legacy_models(legacy: &Path, models_dir: &Path) {
    if !legacy.is_dir() || legacy == models_dir {
        return;
    }
    let entries = match std::fs::read_dir(legacy) {
        Ok(entries) => entries,
        Err(e) => {
            tracing::warn!("Could not migrate legacy models directory: {e}");
            return;
        }
    };
    let mut migrated_any = false;
    for entry in entries.flatten() {
        let item = entry.path();
        let dest = models_dir.join(entry.file_name());
        if dest.exists() {
            continue;
        }
        match move_path(&item, &dest) {
            Ok(()) => migrated_any = true,
            Err(e) => tracing::warn!(
                "Could not migrate legacy model {} -> {}: {}",
                item.display(),
                dest.display(),
                e
            ),
        }
    }
    if migrated_any {
        tracing::info!(
            "Migrated profile models into shared cache: {}",
            models_dir.display()
        );
    }
    let _ = std::fs::remove_dir(legacy); // only succeeds when empty
}

/// `shutil.move`: rename, or copy + delete across file systems.
fn move_path(from: &Path, to: &Path) -> std::io::Result<()> {
    if std::fs::rename(from, to).is_ok() {
        return Ok(());
    }
    copy_recursive(from, to)?;
    if from.is_dir() {
        std::fs::remove_dir_all(from)
    } else {
        std::fs::remove_file(from)
    }
}

fn copy_recursive(from: &Path, to: &Path) -> std::io::Result<()> {
    if from.is_dir() {
        std::fs::create_dir_all(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            copy_recursive(&entry.path(), &to.join(entry.file_name()))?;
        }
        Ok(())
    } else {
        std::fs::copy(from, to).map(|_| ())
    }
}

/// Parses config.yaml text: `yaml.safe_load(f) or {}`.
pub fn parse_config_yaml(text: &str, path: &Path) -> Result<Mapping, ConfigError> {
    let yaml_err = |message: String| ConfigError::Yaml {
        path: path.to_path_buf(),
        message,
    };
    if text.trim().is_empty() {
        return Ok(Mapping::new());
    }
    let value: Value = serde_norway::from_str(text).map_err(|e| yaml_err(e.to_string()))?;
    match value {
        Value::Mapping(m) => Ok(m),
        // Python's `or {}` treats every falsy document as empty.
        Value::Null | Value::Bool(false) => Ok(Mapping::new()),
        Value::Sequence(s) if s.is_empty() => Ok(Mapping::new()),
        Value::String(s) if s.is_empty() => Ok(Mapping::new()),
        Value::Number(n) if n.as_f64() == Some(0.0) => Ok(Mapping::new()),
        other => Err(yaml_err(format!("expected a mapping, got {other:?}"))),
    }
}

/// Validates a config tree the way `load_settings` does: env overrides, model
/// validation, runtime adjustments. No file system access.
pub fn settings_from_mapping(
    mut config: Mapping,
    env: &RuntimeEnv,
    data_dir: &Path,
) -> Result<AppSettings, ConfigError> {
    apply_env_overrides(&mut config, &env.overrides);
    let mut settings = AppSettings::from_yaml_value(Value::Mapping(config))?;
    settings.finalize(env, data_dir);
    Ok(settings)
}

/// Build the file to save from a submitted copy of the effective settings.
/// Managed fields keep their original YAML values, including absent keys.
pub fn file_settings_for_save(
    incoming: &AppSettings,
    current: &AppSettings,
    stored: &Mapping,
    env: &RuntimeEnv,
) -> Mapping {
    let mut file = incoming.to_saved_value();
    let mut preserve = |path: &[&str]| restore_file_value(&mut file, Some(stored), path);
    if env.is_docker {
        preserve(&["general", "media_dirs"]);
    } else {
        preserve(&["general", "presentation_mode"]);
    }
    let mut managed_preset = false;
    for (key, _) in &env.overrides {
        let Some(path) = override_path(key) else {
            continue;
        };
        let path: Vec<_> = path.iter().map(String::as_str).collect();
        preserve(&path);

        managed_preset |= path == ["face_recognition", "preset"];
    }

    let stored_preset_missing = stored
        .get("face_recognition")
        .and_then(Value::as_mapping)
        .is_some_and(|face| !face.contains_key("preset"));
    let preset = FaceRecognitionSettings::preset_values(current.face_recognition.preset);
    let keep_inferred_preset = stored_preset_missing
        && incoming.face_recognition.preset == current.face_recognition.preset
        && (preset.is_some() || incoming.face_recognition == current.face_recognition);
    // Inferred presets can include near-matching thresholds in older files.
    // An unrelated save must keep those values and the omitted preset label.
    if managed_preset || keep_inferred_preset {
        preserve(&["face_recognition", "preset"]);
        if let Some(preset) = preset {
            let Value::Mapping(fields) =
                serde_norway::to_value(preset).expect("preset fields serialize")
            else {
                unreachable!("preset fields serialize to a mapping");
            };
            for field in fields.keys().filter_map(Value::as_str) {
                preserve(&["face_recognition", field]);
            }
        }
    }
    file
}

fn restore_file_value(file: &mut Mapping, stored: Option<&Mapping>, path: &[&str]) {
    let Some((key, tail)) = path.split_first() else {
        return;
    };
    let stored = stored.and_then(|map| map.get(*key));
    if tail.is_empty() {
        match stored {
            Some(value) => {
                file.insert((*key).into(), value.clone());
            }
            None => {
                file.shift_remove(*key);
            }
        }
    } else {
        let stored = stored.and_then(Value::as_mapping);
        if let Some(Value::Mapping(child)) = file.get_mut(*key) {
            restore_file_value(child, stored, tail);
        } else if stored.is_some() {
            let mut child = Mapping::new();
            restore_file_value(&mut child, stored, tail);
            if !child.is_empty() {
                file.insert((*key).into(), Value::Mapping(child));
            }
        }
    }
}

/// `save_settings`: writes `<data_dir>/config.yaml`.
pub fn save_settings(settings: &AppSettings, data_dir: &Path) -> Result<(), ConfigError> {
    let path = data_dir.join(CONFIG_FILE);
    write_settings_file(&path, settings.to_saved_yaml().as_bytes()).map_err(io_err(&path))
}

/// Replace a settings file atomically, preserving an existing symlink and permissions.
#[cfg(not(target_arch = "wasm32"))]
pub fn write_settings_file(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    use std::io::{ErrorKind, Write};

    let (path, permissions) = match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_symlink() => {
            let resolved = path.canonicalize()?;
            let permissions = std::fs::metadata(&resolved)?.permissions();
            (resolved, Some(permissions))
        }
        Ok(metadata) => (path.to_path_buf(), Some(metadata.permissions())),
        Err(error) if error.kind() == ErrorKind::NotFound => (path.to_path_buf(), None),
        Err(error) => return Err(error),
    };
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(contents)?;
    if let Some(permissions) = permissions {
        temporary.as_file().set_permissions(permissions)?;
    }
    temporary.as_file().sync_all()?;
    temporary.persist(path).map_err(|error| error.error)?;
    Ok(())
}

#[cfg(target_arch = "wasm32")]
pub fn write_settings_file(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    std::fs::write(path, contents)
}

/// `load_settings`: resolve the active profile, seed config.yaml if missing,
/// load it with the env overrides, then create the profile directories.
pub fn load_settings(env: &RuntimeEnv) -> Result<AppSettings, ConfigError> {
    let data_dir = user_data_path(env)?;
    load_profile_settings(env, &data_dir)
}

/// Load a resolved profile directory without changing the saved selection.
pub fn load_profile_settings(
    env: &RuntimeEnv,
    data_dir: &Path,
) -> Result<AppSettings, ConfigError> {
    let path = data_dir.join(CONFIG_FILE);
    let settings = match std::fs::read_to_string(&path) {
        Ok(text) => settings_from_mapping(parse_config_yaml(&text, &path)?, env, data_dir)?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let defaults = AppSettings::new_profile_defaults();
            let effective = settings_from_mapping(defaults.to_saved_value(), env, data_dir)?;
            save_settings(&defaults, data_dir)?;
            effective
        }
        Err(error) => return Err(io_err(&path)(error)),
    };
    settings.ensure_dirs()?;
    Ok(settings)
}
