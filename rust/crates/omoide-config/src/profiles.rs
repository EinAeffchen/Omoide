//! Profiles: `bootstrap.yaml` in the OS config dir remembers which data
//! directory (profile) is active (`app/config/profiles.py`).
//!
//! The file is read and written as a generic mapping so unknown keys survive,
//! exactly like Python's `read_bootstrap`/`write_bootstrap` dict round-trip.

use crate::env::RuntimeEnv;
use crate::load::{CONFIG_FILE, ConfigError, io_err, parse_config_yaml, write_settings_file};
use serde_norway::{Mapping, Value};
use std::io;
use std::path::{Path, PathBuf};

/// Read the saved selection. A missing bootstrap is normal on first launch.
pub fn read_bootstrap(env: &RuntimeEnv) -> Result<Mapping, ConfigError> {
    let path = env.bootstrap_file();
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            let bootstrap = parse_config_yaml(&text, &path)?;
            if bootstrap
                .get("active_profile")
                .is_some_and(|value| !value.is_null() && value.as_str().is_none())
            {
                return Err(ConfigError::Yaml {
                    path,
                    message: "active_profile must be a path".into(),
                });
            }
            Ok(bootstrap)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Mapping::new()),
        Err(error) => Err(io_err(&path)(error)),
    }
}

/// `write_bootstrap(data)`.
pub fn write_bootstrap(env: &RuntimeEnv, data: &Mapping) -> std::io::Result<()> {
    let path = env.bootstrap_file();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let text = crate::to_yaml_string(data).map_err(std::io::Error::other)?;
    write_settings_file(&path, text.as_bytes())
}

/// One `profiles` entry.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Profile {
    pub name: String,
    pub path: String,
}

/// The `profiles` list (entries that are not `{name, path}` mappings are skipped).
pub fn list_profiles(bootstrap: &Mapping) -> Vec<Profile> {
    let Some(Value::Sequence(items)) = bootstrap.get("profiles") else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let m = item.as_mapping()?;
            Some(Profile {
                name: m.get("name")?.as_str()?.to_owned(),
                path: m.get("path")?.as_str()?.to_owned(),
            })
        })
        .collect()
}

/// `active_profile` when set to a non-empty string.
pub fn active_profile(bootstrap: &Mapping) -> Option<String> {
    bootstrap
        .get("active_profile")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn profile_entry(name: &str, path: &str) -> Value {
    let mut m = Mapping::new();
    m.insert("name".into(), name.into());
    m.insert("path".into(), path.into());
    Value::Mapping(m)
}

/// Resolve the saved profile, or initialize the default profile on first run.
///
/// - Docker: always `/app/data`.
/// - A saved selection must be accessible. An empty external mount point can
///   still exist while its volume is offline, so look for the profile's files.
/// - No active profile: write a bootstrap with the default profile (the config dir).
pub fn user_data_path(env: &RuntimeEnv) -> Result<PathBuf, ConfigError> {
    if env.is_docker {
        let p = PathBuf::from("/app/data");
        std::fs::create_dir_all(&p).map_err(io_err(&p))?;
        return Ok(p);
    }

    let bootstrap = read_bootstrap(env)?;
    if let Some(active) = active_profile(&bootstrap) {
        let path = PathBuf::from(active);
        check_selected_profile(env, &path).map_err(|source| ConfigError::ProfileUnavailable {
            path: path.clone(),
            source,
        })?;
        return Ok(path);
    }

    activate_default_profile(env, bootstrap)
}

/// Make the default profile (the config dir) the saved selection. The user
/// asks for this when the selected profile is unavailable, so that profile
/// stays listed and can be selected again once its drive is back.
pub fn switch_to_default_profile(env: &RuntimeEnv) -> Result<PathBuf, ConfigError> {
    let mut bootstrap = read_bootstrap(env)?;
    if let Some(previous) = active_profile(&bootstrap) {
        let name = Path::new(&previous)
            .file_name()
            .map_or_else(|| "Profile".into(), |name| name.to_string_lossy());
        list_profile(&mut bootstrap, &name, &previous);
    }
    activate_default_profile(env, bootstrap)
}

fn activate_default_profile(
    env: &RuntimeEnv,
    mut bootstrap: Mapping,
) -> Result<PathBuf, ConfigError> {
    let default_profile = &env.config_dir;
    std::fs::create_dir_all(default_profile).map_err(io_err(default_profile))?;
    let default_str = path_str(default_profile);
    list_profile(&mut bootstrap, "Default", &default_str);
    bootstrap.insert("active_profile".into(), default_str.into());
    write_bootstrap(env, &bootstrap).map_err(io_err(&env.bootstrap_file()))?;
    Ok(default_profile.clone())
}

/// Add a profile to the list unless its path is already there.
fn list_profile(bootstrap: &mut Mapping, name: &str, path: &str) {
    if list_profiles(bootstrap)
        .iter()
        .any(|profile| profile.path == path)
    {
        return;
    }
    let entry = profile_entry(name, path);
    match bootstrap.get_mut("profiles") {
        Some(Value::Sequence(profiles)) => profiles.push(entry),
        _ => {
            bootstrap.insert("profiles".into(), Value::Sequence(vec![entry]));
        }
    }
}

pub fn has_profile_files(path: &Path) -> bool {
    path.join(CONFIG_FILE).is_file() || path.join("database/omoide.db").is_file()
}

fn check_selected_profile(env: &RuntimeEnv, path: &Path) -> io::Result<()> {
    std::fs::read_dir(path)?;
    if path == env.config_dir || has_profile_files(path) {
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "The profile folder contains neither config.yaml nor a library database",
    ))
}

fn path_str(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_bootstrap_creates_default_profile() {
        let dir = tempfile::tempdir().unwrap();
        let env = RuntimeEnv::isolated(dir.path().join("omoide"));
        let data = user_data_path(&env).unwrap();
        assert_eq!(data, env.config_dir);
        let b = read_bootstrap(&env).unwrap();
        assert_eq!(
            active_profile(&b).as_deref(),
            Some(path_str(&data).as_str())
        );
        assert_eq!(
            list_profiles(&b),
            vec![Profile {
                name: "Default".into(),
                path: path_str(&data)
            }]
        );
    }

    #[test]
    fn invalid_bootstrap_stops_startup_without_overwriting_the_selection() {
        let dir = tempfile::tempdir().unwrap();
        let env = RuntimeEnv::isolated(dir.path());
        for contents in ["active_profile: [unclosed", "active_profile: 42\n"] {
            std::fs::write(env.bootstrap_file(), contents).unwrap();
            assert!(matches!(
                crate::load_settings(&env),
                Err(ConfigError::Yaml { .. })
            ));
            assert_eq!(
                std::fs::read_to_string(env.bootstrap_file()).unwrap(),
                contents
            );
            assert!(!env.config_dir.join(CONFIG_FILE).exists());
        }
    }

    #[test]
    fn existing_active_profile_and_unknown_keys_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let env = RuntimeEnv::isolated(dir.path().join("omoide"));
        let profile = dir.path().join("lib");
        let mut b = Mapping::new();
        b.insert("active_profile".into(), path_str(&profile).into());
        b.insert("profiles".into(), Value::Sequence(vec![]));
        b.insert("custom".into(), 1.into());
        std::fs::create_dir(&profile).unwrap();
        std::fs::write(profile.join(CONFIG_FILE), "{}").unwrap();
        write_bootstrap(&env, &b).unwrap();
        assert_eq!(user_data_path(&env).unwrap(), profile);
        assert!(profile.is_dir());
        assert_eq!(read_bootstrap(&env).unwrap(), b, "bootstrap untouched");
    }

    #[test]
    fn unavailable_profile_is_never_recreated_and_retry_uses_it_after_restore() {
        let dir = tempfile::tempdir().unwrap();
        let env = RuntimeEnv::isolated(dir.path().join("omoide"));
        let profile = dir.path().join("external");
        let parked = dir.path().join("unmounted");
        std::fs::create_dir(&profile).unwrap();
        std::fs::write(profile.join(CONFIG_FILE), "scan:\n  auto_scan: true\n").unwrap();
        let mut b = Mapping::new();
        b.insert("active_profile".into(), path_str(&profile).into());
        write_bootstrap(&env, &b).unwrap();
        let bootstrap = std::fs::read(env.bootstrap_file()).unwrap();

        std::fs::rename(&profile, &parked).unwrap();
        assert!(
            matches!(user_data_path(&env), Err(ConfigError::ProfileUnavailable { path, .. }) if path == profile)
        );
        assert!(!profile.exists());

        // On some systems an unmounted volume leaves an empty directory.
        std::fs::create_dir(&profile).unwrap();
        assert!(
            matches!(user_data_path(&env), Err(ConfigError::ProfileUnavailable { path, .. }) if path == profile)
        );
        assert_eq!(std::fs::read_dir(&profile).unwrap().count(), 0);

        std::fs::remove_dir(&profile).unwrap();
        std::fs::rename(&parked, &profile).unwrap();
        let settings = crate::load_settings(&env).unwrap();
        assert_eq!(settings.general.data_dir, profile);
        assert!(settings.scan.auto_scan);
        assert_eq!(std::fs::read(env.bootstrap_file()).unwrap(), bootstrap);
        assert!(!env.config_dir.join(CONFIG_FILE).exists());
    }

    #[test]
    fn switching_to_default_keeps_the_unavailable_profile_listed() {
        let dir = tempfile::tempdir().unwrap();
        let env = RuntimeEnv::isolated(dir.path().join("omoide"));
        let profile = dir.path().join("external");
        let mut b = Mapping::new();
        b.insert("active_profile".into(), path_str(&profile).into());
        b.insert("custom".into(), 1.into());
        write_bootstrap(&env, &b).unwrap();

        assert_eq!(switch_to_default_profile(&env).unwrap(), env.config_dir);
        // A second call changes nothing.
        switch_to_default_profile(&env).unwrap();

        let settings = crate::load_settings(&env).unwrap();
        assert_eq!(settings.general.data_dir, env.config_dir);
        assert!(!settings.general.presentation_mode);
        let b = read_bootstrap(&env).unwrap();
        assert_eq!(b.get("custom"), Some(&1.into()));
        assert_eq!(
            list_profiles(&b),
            [("external", &profile), ("Default", &env.config_dir)].map(|(name, path)| Profile {
                name: name.into(),
                path: path_str(path),
            })
        );
        assert!(!profile.exists());
    }
}
