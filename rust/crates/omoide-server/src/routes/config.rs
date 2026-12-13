//! `app/api/config.py`: the settings (read, save, reload), the RAM++ model
//! status and the profiles. The whole router is closed in presentation mode
//! (`presentation::writable_guard`). The desktop event loop owns the native picker.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use omoide_config::profiles::{active_profile, read_bootstrap, user_data_path, write_bootstrap};
use omoide_config::pypath::{expand_user, is_within, resolve_path_safe};
use omoide_config::yaml::{Mapping, Value as Yaml};
use omoide_config::{AppSettings, ConfigError, GeneralSettings, TaggingBackend};
use omoide_db::repo::tasks as task_repo;
use omoide_ml::tagging::{py_strip, sanitize_custom_tag_list};
use omoide_tasks::custom_tagging;
use omoide_tasks::media_processing::delete_record;
use serde_json::{Value, json};

use crate::body::Body;
use crate::error::{ApiError, ApiResult, ValidationItem};
use crate::launch::spawn_job;
use crate::params::Checks;
use crate::routes::{no_content, with_session};
use crate::state::AppState;

// ---- settings ----

/// `GET /api/config/pick-directory`: cancellation is a successful empty path.
pub async fn pick_directory(State(state): State<Arc<AppState>>) -> ApiResult<Json<Value>> {
    docker_guard(&state, "Folder picker not available in Docker.")?;
    let picker = state.directory_picker.get().ok_or_else(|| {
        ApiError::internal("Folder picker failed: no desktop window is available.")
    })?;
    let _permit = state
        .directory_picker_gate
        .try_acquire()
        .map_err(|_| ApiError::new(StatusCode::CONFLICT, "A folder picker is already open."))?;
    let path = picker()
        .await
        .map_err(|e| ApiError::internal(format!("Folder picker failed: {e}")))?
        .map_err(|e| ApiError::internal(format!("Folder picker failed: {e}")))?;
    Ok(Json(json!({"path": path})))
}

/// `reload_settings()`: loads config.yaml of the active profile again and
/// applies it: the settings, the database (a new pool when the profile's
/// database changed, migrations either way), the CLIP encoder and the
/// processors (reloaded on next use), the log file, RAM++ preparation.
pub async fn reload_settings(state: &Arc<AppState>) -> ApiResult<()> {
    tracing::info!("Reloading settings...");
    let env = state.env.clone();
    let new = tokio::task::spawn_blocking(move || omoide_config::load_settings(&env))
        .await
        .map_err(ApiError::internal)?
        .map_err(settings_load_error)?;
    let old_db = state.settings().general.database_path();
    let new_db = new.general.database_path();
    state.set_settings(new);
    let settings = state.settings();

    let mut db_ok = true;
    if new_db != old_db {
        match omoide_db::connect(&new_db).await {
            Ok(pool) => state.set_pool(pool),
            Err(e) => {
                db_ok = false;
                tracing::warn!("Could not reset database engine or run migrations: {e}");
            }
        }
    }
    if db_ok
        && let Err(e) =
            omoide_db::prepare_database(&state.pool(), settings.ai.clip_model_embedding_size())
                .await
    {
        tracing::warn!("Could not reset database engine or run migrations: {e}");
    }

    omoide_ml::clip::reset_clip_encoder();
    // A running task holds the processors; they are dropped once it is
    // done instead of waiting for it here.
    let registry = state.registry.clone();
    if let Err(e) = std::thread::Builder::new()
        .name("reset-processors".into())
        .spawn(move || registry.reset())
    {
        tracing::warn!("Could not reset processors after config reload: {e}");
    }
    let g = &settings.general;
    omoide_config::logging::configure_file_logging(&g.data_dir.join("logs"));
    tracing::info!(
        "Active profile: data_dir={} omoide_dir={} thumb_dir={} db_dir={}",
        g.data_dir.display(),
        g.omoide_dir().display(),
        g.thumb_dir().display(),
        g.database_dir().display()
    );
    tracing::info!("Settings reloaded successfully.");
    prepare_ram_model(&settings);
    Ok(())
}

fn settings_load_error(error: ConfigError) -> ApiError {
    match error {
        ConfigError::ProfileUnavailable { .. } => ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            format!("{error}. Reconnect the drive and retry."),
        ),
        _ => ApiError::internal(error),
    }
}

fn prepare_ram_model(settings: &AppSettings) {
    if settings.tagging.auto_tagging && settings.tagging.backend == TaggingBackend::Hybrid {
        omoide_ml::ram::models::prepare_ram_model_in_background(
            &settings.general.models_dir(),
            settings.tagging.ram_model_path.as_deref(),
        );
    }
}

/// `POST /api/config/reload` (204): reload, then reschedule the auto-scan.
pub async fn reload_settings_endpoint(State(state): State<Arc<AppState>>) -> ApiResult<Response> {
    reload_settings(&state).await?;
    let st = state.clone();
    if let Err(e) = tokio::task::spawn_blocking(move || st.configure_auto_scan()).await {
        tracing::warn!("Failed to reconfigure auto-scan scheduler after reload: {e}");
    }
    Ok(no_content())
}

/// `GET /api/config/`: the settings with the computed paths.
pub async fn get_settings(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(state.settings().to_api_json())
}

/// The settings model of `SaveSettingsRequest | AppSettings` and the
/// acknowledgement flag.
///
/// Fix F166: a body with a `settings` key is a `SaveSettingsRequest`; an
/// invalid `settings` is a 422. Python's union then fell back to
/// `AppSettings` (every field has a default, the unknown key is ignored)
/// and saved a default configuration.
fn save_payload(headers: &HeaderMap, bytes: &[u8]) -> ApiResult<(AppSettings, bool)> {
    let mut checks = Checks::new();
    let body = Body::parse(headers, bytes, &mut checks)?;
    let Some(object) = body.object() else {
        checks.finish()?;
        return Err(ApiError::internal("body not validated"));
    };
    let (raw, loc, acknowledge) = if let Some(inner) = object.get("settings") {
        let ack = body.bool_or(&mut checks, "acknowledge_media_dir_removals", false);
        (inner.clone(), crate::loc!["body", "settings"], ack)
    } else {
        (
            Value::Object(object.clone()),
            crate::loc!["body"],
            Some(false),
        )
    };
    let settings = match AppSettings::from_json_value(raw.clone()) {
        Ok(s) => Some(s),
        Err(e) => {
            checks.push(ValidationItem::new(
                "value_error",
                loc,
                format!("Value error, {e}"),
                raw,
            ));
            None
        }
    };
    checks.finish()?;
    match (settings, acknowledge) {
        (Some(s), Some(a)) => Ok((s, a)),
        _ => Err(ApiError::internal("body not validated")),
    }
}

/// `_removed_media_dirs`: the resolved media dirs the new settings drop,
/// sorted case-insensitively.
fn removed_media_dirs(current: &GeneralSettings, incoming: &GeneralSettings) -> Vec<PathBuf> {
    let incoming: HashSet<PathBuf> = incoming
        .resolved_media_dirs()
        .into_iter()
        .map(|(p, _)| p)
        .collect();
    let mut removed: Vec<PathBuf> = current
        .resolved_media_dirs()
        .into_iter()
        .map(|(p, _)| p)
        .filter(|p| !incoming.contains(p))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    removed.sort_by_key(|p| p.to_string_lossy().to_lowercase());
    removed
}

/// `_media_ids_under_dirs`: media whose resolved path lies in one of `dirs`.
async fn media_ids_under_dirs(state: &Arc<AppState>, dirs: Vec<PathBuf>) -> ApiResult<Vec<i64>> {
    let rows: Vec<(i64, String)> = {
        let mut c = state.pool().acquire().await?;
        sqlx::query_as("SELECT media.id, media.path FROM media")
            .fetch_all(&mut *c)
            .await?
    };
    tokio::task::spawn_blocking(move || {
        rows.into_iter()
            .filter(|(_, path)| {
                let resolved = resolve_path_safe(Path::new(path));
                dirs.iter().any(|base| is_within(&resolved, base))
            })
            .map(|(id, _)| id)
            .collect()
    })
    .await
    .map_err(ApiError::internal)
}

/// `schedule_custom_auto_tagging(tags)`: an `auto_tag_custom` task when
/// there are tags and media to tag.
async fn schedule_custom_auto_tagging(state: &Arc<AppState>, tags: Vec<String>) -> ApiResult<()> {
    let tags = sanitize_custom_tag_list(&tags);
    if tags.is_empty() {
        return Ok(());
    }
    let mut c = state.pool().acquire().await?;
    if custom_tagging::count_media(&mut c).await? == 0 {
        return Ok(());
    }
    let id = task_repo::create(&mut c, custom_tagging::TASK_TYPE).await?;
    drop(c);
    spawn_job(
        state.clone(),
        id,
        Box::new(move |s, ctx, task_id| custom_tagging::run_queued(s, ctx, task_id, &tags)),
    );
    Ok(())
}

/// `POST /api/config/`: validates and saves the settings (config.yaml of
/// the active profile; the running settings change with the next reload).
/// Removing media dirs that still hold media needs the acknowledgement and
/// deletes those records. New custom tags start an `auto_tag_custom` task.
pub async fn save_settings_endpoint(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    bytes: Bytes,
) -> ApiResult<Json<Value>> {
    let (mut incoming, acknowledge) = save_payload(&headers, &bytes)?;
    let current = state.settings();
    // F19: the runtime values (`is_binary`, `is_docker`, `data_dir`) win
    // over the payload's.
    incoming.finalize(&state.env, &current.general.data_dir);

    let removed = removed_media_dirs(&current.general, &incoming.general);
    if !removed.is_empty() {
        let ids = media_ids_under_dirs(&state, removed.clone()).await?;
        let shown: Vec<String> = removed
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        if !ids.is_empty() && !acknowledge {
            return Err(ApiError::Http {
                status: StatusCode::CONFLICT,
                detail: json!({
                    "message": "Removing media directories removes indexed media records for those directories.",
                    "removed_media_dirs": shown,
                    "media_records_to_remove": ids.len(),
                    "requires_acknowledgement": true,
                }),
            });
        }
        if !ids.is_empty() {
            tracing::warn!(
                "Purging {} media records after media directory removal: {}",
                ids.len(),
                shown.join(", ")
            );
            with_session(&state, move |s, ctx| {
                for id in &ids {
                    delete_record(ctx, s, *id).map_err(ApiError::internal)?;
                }
                Ok(())
            })
            .await?;
        }
    }

    let incoming_custom = sanitize_custom_tag_list(&incoming.tagging.custom_tags);
    let existing: HashSet<String> = sanitize_custom_tag_list(&current.tagging.custom_tags)
        .iter()
        .map(|t| t.to_lowercase())
        .collect();
    let mut seen = HashSet::new();
    let new_tags: Vec<String> = incoming_custom
        .iter()
        .filter(|t| {
            let key = t.to_lowercase();
            !existing.contains(&key) && seen.insert(key)
        })
        .cloned()
        .collect();
    incoming.tagging.custom_tags = incoming_custom;
    let data_dir = current.general.data_dir.clone();
    let to_save = incoming.clone();
    tokio::task::spawn_blocking(move || omoide_config::save_settings(&to_save, &data_dir))
        .await
        .map_err(ApiError::internal)?
        .map_err(ApiError::internal)?;

    prepare_ram_model(&incoming);
    if !new_tags.is_empty() && incoming.tagging.auto_tagging {
        schedule_custom_auto_tagging(&state, new_tags).await?;
    }
    Ok(Json(incoming.to_api_json()))
}

/// `GET /api/config/ram-model`.
pub async fn get_ram_model_status(State(state): State<Arc<AppState>>) -> Json<Value> {
    let settings = state.settings();
    let t = &settings.tagging;
    if !t.auto_tagging || t.backend != TaggingBackend::Hybrid {
        return Json(json!({"status": "disabled", "mode": "automatic", "error": null}));
    }
    let models_dir = settings.general.models_dir();
    let configured = t.ram_model_path.clone();
    let status = tokio::task::spawn_blocking(move || {
        omoide_ml::ram::models::ram_model_status(&models_dir, configured.as_deref())
    })
    .await
    .unwrap_or_default();
    Json(Value::Object(status))
}

// ---- profiles ----

fn yaml_to_json(value: &Yaml) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

fn path_str(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

fn docker_guard(state: &AppState, detail: &str) -> ApiResult<()> {
    if state.settings().general.is_docker {
        return Err(ApiError::bad_request(detail));
    }
    Ok(())
}

/// `GET /api/config/profiles`: the bootstrap's active profile and list.
pub async fn list_profiles(State(state): State<Arc<AppState>>) -> ApiResult<Json<Value>> {
    docker_guard(&state, "Profiles not supported in Docker.")?;
    let bs = read_bootstrap(&state.env);
    let active = bs
        .get("active_profile")
        .map(yaml_to_json)
        .unwrap_or_else(|| Value::from(path_str(&state.settings().general.data_dir)));
    let profiles = bs
        .get("profiles")
        .map(yaml_to_json)
        .unwrap_or_else(|| json!([]));
    Ok(Json(json!({"active_path": active, "profiles": profiles})))
}

/// `GET /api/config/profile-health`: whether the active profile exists and
/// has a database and thumbnails (nothing is created).
pub async fn profile_health(State(state): State<Arc<AppState>>) -> Json<Value> {
    let settings = state.settings();
    let bs = read_bootstrap(&state.env);
    let active_path = bs
        .get("active_profile")
        .and_then(Yaml::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| path_str(&settings.general.data_dir));
    let active_exists = Path::new(&active_path).exists();
    let has_db = settings.general.database_dir().join("omoide.db").exists();
    let thumb_dir = settings.general.thumb_dir();
    let has_thumbs = std::fs::read_dir(&thumb_dir).is_ok_and(|mut d| d.next().is_some());
    Json(json!({
        "active_path": active_path,
        "active_exists": active_exists,
        "has_db": has_db,
        "has_thumbs": has_thumbs,
    }))
}

/// `_assert_no_active_tasks`: profile changes wait for running tasks.
async fn assert_no_active_tasks(state: &AppState) -> ApiResult<()> {
    let mut c = state.pool().acquire().await?;
    let running: Option<String> =
        sqlx::query_scalar("SELECT id FROM processingtask WHERE status = 'running' LIMIT 1")
            .fetch_optional(&mut *c)
            .await?;
    if running.is_some() {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Profile changes are blocked while processing tasks are running. \
             Please wait for tasks to finish.",
        ));
    }
    Ok(())
}

/// `_sanitize_profile_path`: drops the first `.omoide` component, so a
/// profile is never rooted inside another profile's internal directory.
fn sanitize_profile_path(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    let mut dropped = false;
    for c in p.components() {
        if !dropped && matches!(c, Component::Normal(n) if n == ".omoide") {
            dropped = true;
            continue;
        }
        out.push(c.as_os_str());
    }
    out
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// `AppSettings().model_dump(mode="json")` without the runtime paths: the
/// config.yaml a new profile starts with.
fn default_profile_config(state: &AppState) -> String {
    let mut defaults = AppSettings::default();
    defaults.finalize(&state.env, &state.settings().general.data_dir);
    let mut value = match omoide_config::yaml::to_value(&defaults) {
        Ok(Yaml::Mapping(m)) => m,
        _ => Mapping::new(),
    };
    if let Some(Yaml::Mapping(general)) = value.get_mut("general") {
        general.shift_remove("data_dir");
        general.shift_remove("static_dir");
    }
    omoide_config::yaml::to_string(&value).unwrap_or_default()
}

fn write_default_config(state: &AppState, dest: &Path) {
    // Python ignores a failed write; the profile then starts from defaults.
    let _ = std::fs::write(dest.join("config.yaml"), default_profile_config(state));
}

fn profiles_of(bs: &Mapping) -> Vec<Yaml> {
    match bs.get("profiles") {
        Some(Yaml::Sequence(items)) => items.clone(),
        _ => Vec::new(),
    }
}

fn entry_path(entry: &Yaml) -> Option<&str> {
    entry.as_mapping()?.get("path")?.as_str()
}

fn same_profile_path(a: &str, b: &str) -> bool {
    let a = resolve_path_safe(Path::new(a));
    let b = resolve_path_safe(Path::new(b));
    is_within(&a, &b) && is_within(&b, &a)
}

fn profile_entry(name: &str, path: &str) -> Yaml {
    let mut m = Mapping::new();
    m.insert("name".into(), name.into());
    m.insert("path".into(), path.into());
    Yaml::Mapping(m)
}

/// Lists `dest` (if it isn't yet) and makes it the active profile.
fn activate_profile(state: &AppState, name: &str, dest: &str) -> ApiResult<()> {
    let mut bs = read_bootstrap(&state.env);
    let mut profiles = profiles_of(&bs);
    if !profiles
        .iter()
        .any(|p| entry_path(p).is_some_and(|path| same_profile_path(path, dest)))
    {
        profiles.push(profile_entry(name, dest));
    }
    bs.insert("profiles".into(), Yaml::Sequence(profiles));
    bs.insert("active_profile".into(), dest.into());
    write_bootstrap(&state.env, &bs).map_err(ApiError::internal)
}

/// A `{path, name?}` profile request.
fn profile_request(
    headers: &HeaderMap,
    bytes: &[u8],
    with_name: bool,
) -> ApiResult<(String, Option<String>)> {
    let mut checks = Checks::new();
    let body = Body::parse(headers, bytes, &mut checks)?;
    let path = body.str(&mut checks, "path");
    let name = if with_name {
        body.opt_str(&mut checks, "name")
    } else {
        Some(None)
    };
    checks.finish()?;
    match (path, name) {
        (Some(p), Some(n)) => Ok((p, n)),
        _ => Err(ApiError::internal("body not validated")),
    }
}

/// `POST /api/config/profiles/switch` (204): makes the directory the
/// active profile (created with a default config.yaml when it has none)
/// and reloads.
pub async fn switch_profile(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    bytes: Bytes,
) -> ApiResult<Response> {
    let (path, _) = profile_request(&headers, &bytes, false)?;
    docker_guard(&state, "Switching profiles not supported in Docker.")?;
    assert_no_active_tasks(&state).await?;
    let dest = resolve_path_safe(&sanitize_profile_path(&expand_user(Path::new(&path))));
    let dest_path = path_str(&dest);
    if active_profile(&read_bootstrap(&state.env))
        .is_some_and(|active| same_profile_path(&active, &dest_path))
    {
        user_data_path(&state.env).map_err(settings_load_error)?;
    }
    std::fs::create_dir_all(&dest).map_err(ApiError::internal)?;
    if !dest.join("config.yaml").exists() {
        write_default_config(&state, &dest);
    }
    let name = match file_name(&dest) {
        n if n.is_empty() => "Profile".to_owned(),
        n => n,
    };
    activate_profile(&state, &name, &dest_path)?;
    reload_settings(&state).await?;
    Ok(no_content())
}

/// `POST /api/config/profiles/create` (204): a new empty profile (`path`,
/// or `path/name` unless the path already ends with the name), activated.
pub async fn create_profile(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    bytes: Bytes,
) -> ApiResult<Response> {
    let (path, name) = profile_request(&headers, &bytes, true)?;
    docker_guard(&state, "Creating profiles not supported in Docker.")?;
    assert_no_active_tasks(&state).await?;
    let base = sanitize_profile_path(&expand_user(Path::new(&path)));
    let name = name.filter(|n| !n.is_empty());
    let base_name = file_name(&base);
    let chosen = name.clone().unwrap_or_else(|| match base_name.as_str() {
        "" => "Profile".to_owned(),
        n => n.to_owned(),
    });
    let provided_name = match py_strip(&chosen) {
        "" => "Profile".to_owned(),
        n => n.to_owned(),
    };
    let dest = if name.is_some() && base_name.to_lowercase() != provided_name.to_lowercase() {
        base.join(&provided_name)
    } else {
        base
    };
    let dest = resolve_path_safe(&dest);
    if dest.exists() {
        let mut entries = std::fs::read_dir(&dest).map_err(ApiError::internal)?;
        if entries.next().is_some() {
            return Err(ApiError::bad_request(
                "Destination exists and is not empty.",
            ));
        }
    }
    std::fs::create_dir_all(&dest).map_err(ApiError::internal)?;
    write_default_config(&state, &dest);
    activate_profile(&state, &provided_name, &path_str(&dest))?;
    reload_settings(&state).await?;
    Ok(no_content())
}

/// `POST /api/config/profiles/remove` (204): unlists a profile (never the
/// active one); its files stay.
pub async fn remove_profile(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    bytes: Bytes,
) -> ApiResult<Response> {
    let (path, _) = profile_request(&headers, &bytes, false)?;
    docker_guard(&state, "Removing profiles not supported in Docker.")?;
    assert_no_active_tasks(&state).await?;
    let mut bs = read_bootstrap(&state.env);
    let target = path_str(&resolve_path_safe(Path::new(&path)));
    let active = bs
        .get("active_profile")
        .and_then(Yaml::as_str)
        .filter(|a| !a.is_empty())
        .map(|a| path_str(&resolve_path_safe(Path::new(a))));
    if active.as_deref() == Some(target.as_str()) {
        return Err(ApiError::bad_request(
            "Cannot remove the active profile. Switch to another profile first.",
        ));
    }
    let profiles: Vec<Yaml> = profiles_of(&bs)
        .into_iter()
        .filter(|p| !entry_path(p).is_some_and(|path| same_profile_path(path, &target)))
        .collect();
    bs.insert("profiles".into(), Yaml::Sequence(profiles));
    write_bootstrap(&state.env, &bs).map_err(ApiError::internal)?;
    Ok(no_content())
}

/// `POST /api/config/profiles/add` (204): lists an existing directory as a
/// profile without switching to it.
pub async fn add_profile(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    bytes: Bytes,
) -> ApiResult<Response> {
    let (path, name) = profile_request(&headers, &bytes, true)?;
    docker_guard(&state, "Profiles not supported in Docker.")?;
    assert_no_active_tasks(&state).await?;
    let p = resolve_path_safe(&sanitize_profile_path(&expand_user(Path::new(&path))));
    if !p.is_dir() {
        return Err(ApiError::bad_request(
            "Selected path does not exist or is not a directory.",
        ));
    }
    let mut bs = read_bootstrap(&state.env);
    let mut profiles = profiles_of(&bs);
    let shown = path_str(&p);
    if !profiles
        .iter()
        .any(|e| entry_path(e).is_some_and(|path| same_profile_path(path, &shown)))
    {
        let chosen = name
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| file_name(&p));
        let name = match py_strip(&chosen) {
            "" => "Profile".to_owned(),
            n => n.to_owned(),
        };
        profiles.push(profile_entry(&name, &shown));
        bs.insert("profiles".into(), Yaml::Sequence(profiles));
        write_bootstrap(&state.env, &bs).map_err(ApiError::internal)?;
    }
    Ok(no_content())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_drops_the_first_internal_dir() {
        let p = Path::new("E:/.omoide/test/.omoide/x");
        let parts: Vec<_> = sanitize_profile_path(p)
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect();
        assert_eq!(parts.last().map(String::as_str), Some("x"));
        assert_eq!(parts.iter().filter(|c| *c == ".omoide").count(), 1);
        assert_eq!(
            sanitize_profile_path(Path::new("a/b")),
            PathBuf::from("a/b")
        );
    }
}
