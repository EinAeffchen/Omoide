//! Profiles: `bootstrap.yaml` in the OS config dir remembers which data
//! directory (profile) is active (`app/config/profiles.py`).
//!
//! The file is read and written as a generic mapping so unknown keys survive,
//! exactly like Python's `read_bootstrap`/`write_bootstrap` dict round-trip.

use crate::env::RuntimeEnv;
use serde_norway::{Mapping, Value};
use std::path::{Path, PathBuf};

/// `read_bootstrap()`: the mapping, or empty when missing, unreadable or not a mapping.
pub fn read_bootstrap(env: &RuntimeEnv) -> Mapping {
    std::fs::read_to_string(env.bootstrap_file())
        .ok()
        .and_then(|text| serde_norway::from_str::<Value>(&text).ok())
        .and_then(|v| match v {
            Value::Mapping(m) => Some(m),
            _ => None,
        })
        .unwrap_or_default()
}

/// `write_bootstrap(data)`.
pub fn write_bootstrap(env: &RuntimeEnv, data: &Mapping) -> std::io::Result<()> {
    let path = env.bootstrap_file();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let text = serde_norway::to_string(data).map_err(std::io::Error::other)?;
    std::fs::write(path, text)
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

/// `get_user_data_path()`: resolve (and create) the active profile directory.
///
/// - Docker: always `/app/data`.
/// - Otherwise the bootstrap's `active_profile`. If that directory cannot be
///   created (missing drive, offline share) the default profile becomes
///   active **and the bootstrap is rewritten**, keeping the old entry listed.
/// - No active profile: write a bootstrap with the default profile (the config dir).
pub fn user_data_path(env: &RuntimeEnv) -> std::io::Result<PathBuf> {
    if env.is_docker {
        let p = PathBuf::from("/app/data");
        std::fs::create_dir_all(&p)?;
        return Ok(p);
    }

    let mut bootstrap = read_bootstrap(env);
    let default_profile = env.config_dir.clone();

    if let Some(active) = active_profile(&bootstrap) {
        let p = PathBuf::from(&active);
        match std::fs::create_dir_all(&p) {
            Ok(()) => return Ok(p),
            Err(e) => {
                tracing::warn!(
                    "Active profile '{}' is not accessible; falling back to default profile. Error: {}",
                    p.display(),
                    e
                );
                std::fs::create_dir_all(&default_profile)?;
                let mut profiles = match bootstrap.get("profiles") {
                    Some(Value::Sequence(items)) => items.clone(),
                    _ => Vec::new(),
                };
                let listed = profiles.iter().any(|x| {
                    x.as_mapping()
                        .and_then(|m| m.get("path"))
                        .and_then(Value::as_str)
                        == Some(active.as_str())
                });
                if !listed {
                    profiles.push(profile_entry(&profile_name(&p), &active));
                }
                bootstrap.insert("profiles".into(), Value::Sequence(profiles));
                bootstrap.insert("active_profile".into(), path_str(&default_profile).into());
                if let Err(e) = write_bootstrap(env, &bootstrap) {
                    tracing::warn!("Could not persist the profile fallback: {e}");
                }
                return Ok(default_profile);
            }
        }
    }

    std::fs::create_dir_all(&default_profile)?;
    let mut fresh = Mapping::new();
    let default_str = path_str(&default_profile);
    fresh.insert("active_profile".into(), default_str.clone().into());
    fresh.insert(
        "profiles".into(),
        Value::Sequence(vec![profile_entry("Default", &default_str)]),
    );
    write_bootstrap(env, &fresh)?;
    Ok(default_profile)
}

/// `p.name or "Profile"`.
fn profile_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "Profile".to_owned())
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
        let b = read_bootstrap(&env);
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
    fn existing_active_profile_and_unknown_keys_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let env = RuntimeEnv::isolated(dir.path().join("omoide"));
        let profile = dir.path().join("lib");
        let mut b = Mapping::new();
        b.insert("active_profile".into(), path_str(&profile).into());
        b.insert("profiles".into(), Value::Sequence(vec![]));
        b.insert("custom".into(), 1.into());
        write_bootstrap(&env, &b).unwrap();
        assert_eq!(user_data_path(&env).unwrap(), profile);
        assert!(profile.is_dir());
        assert_eq!(read_bootstrap(&env), b, "bootstrap untouched");
    }

    #[test]
    fn inaccessible_profile_falls_back_and_is_listed() {
        let dir = tempfile::tempdir().unwrap();
        let env = RuntimeEnv::isolated(dir.path().join("omoide"));
        // A regular file in the way makes create_dir_all fail on every OS.
        let blocker = dir.path().join("blocker");
        std::fs::write(&blocker, b"x").unwrap();
        let unreachable = blocker.join("lib");
        let mut b = Mapping::new();
        b.insert("active_profile".into(), path_str(&unreachable).into());
        write_bootstrap(&env, &b).unwrap();

        assert_eq!(user_data_path(&env).unwrap(), env.config_dir);
        let b = read_bootstrap(&env);
        assert_eq!(
            active_profile(&b).as_deref(),
            Some(path_str(&env.config_dir).as_str())
        );
        assert_eq!(
            list_profiles(&b),
            vec![Profile {
                name: "lib".into(),
                path: path_str(&unreachable)
            }]
        );
    }
}
