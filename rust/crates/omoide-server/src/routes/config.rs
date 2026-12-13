//! `app/api/config.py`: the settings (read, save, reload), the RAM++ model
//! status and the profiles. The whole router is closed in presentation mode
//! (`presentation::writable_guard`). The desktop event loop owns the native picker.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use omoide_config::profiles::{active_profile, has_profile_files, read_bootstrap, write_bootstrap};
use omoide_config::pypath::{expand_user, is_within, resolve_path_safe};
use omoide_config::yaml::{Mapping, Value as Yaml};
use omoide_config::{
    AppSettings, CONFIG_FILE, ConfigError, GeneralSettings, TaggingBackend, file_settings_for_save,
    parse_config_yaml, settings_from_mapping, write_settings_file,
};
use omoide_db::SqlitePool;
use omoide_db::repo::media;
use omoide_ml::tagging::{py_strip, sanitize_custom_tag_list};
use omoide_tasks::custom_tagging;
use omoide_tasks::media_processing::cleanup_deleted_files;
use serde_json::{Value, json};

use crate::body::Body;
use crate::error::{ApiError, ApiResult, ValidationItem};
use crate::launch::{TaskLaunch, enqueue, skip_in_contract, spawn_job};
use crate::params::Checks;
use crate::routes::no_content;
use crate::startup::{initialize_clip, prepare_profile_database};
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

async fn prepare_settings_database(
    state: &AppState,
    settings: &AppSettings,
) -> ApiResult<Option<SqlitePool>> {
    let same_database =
        state.settings().general.database_path() == settings.general.database_path();
    if same_database
        && !state.contract_mode()
        && settings.ai.clip_model != state.settings().ai.clip_model
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Change the CLIP model through Configuration ? AI so its index can be built first.",
        ));
    }
    let pool = prepare_profile_database(settings, same_database.then(|| state.pool()))
        .await
        .map_err(|error| ApiError::new(StatusCode::SERVICE_UNAVAILABLE, error))?;
    if !state.contract_mode() {
        initialize_clip(settings, &pool)
            .await
            .map_err(|error| ApiError::new(StatusCode::SERVICE_UNAVAILABLE, error))?;
    }
    Ok((!same_database).then_some(pool))
}

fn apply_settings(state: &Arc<AppState>, settings: AppSettings, pool: Option<SqlitePool>) {
    let previous = state.settings();
    let refresh_ffmpeg =
        pool.is_some() || previous.general.ffmpeg_path != settings.general.ffmpeg_path;
    let ffmpeg = refresh_ffmpeg.then(|| {
        omoide_media::ffmpeg::find_existing_ffmpeg(settings.general.ffmpeg_path.as_deref()).or_else(
            || omoide_media::ffmpeg::locate_binary(&settings.general.data_dir.join("tools/ffmpeg")),
        )
    });
    state.apply_profile(settings, pool, ffmpeg);
    let settings = state.settings();

    omoide_ml::clip::reset_clip_encoder();
    state.registry.reset();
    state.configure_auto_scan();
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
}

fn settings_load_error(error: ConfigError) -> ApiError {
    match error {
        ConfigError::ProfileUnavailable { .. } => ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            format!("{error}. Reconnect the drive and retry."),
        ),
        _ => ApiError::new(StatusCode::SERVICE_UNAVAILABLE, error.to_string()),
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
    let _update = begin_profile_update(&state).await?;
    let env = state.env.clone();
    let settings = tokio::task::spawn_blocking(move || omoide_config::load_settings(&env))
        .await
        .map_err(ApiError::internal)?
        .map_err(settings_load_error)?;
    let pool = prepare_settings_database(&state, &settings).await?;
    apply_settings(&state, settings, pool);
    Ok(no_content())
}

/// `GET /api/config/`: the settings with the computed paths.
pub async fn get_settings(State(state): State<Arc<AppState>>) -> Response {
    let _lease = state.profile_gate.read().await;
    let mut response = Json(state.settings().to_api_json()).into_response();
    if state.contract_mode() {
        response
            .headers_mut()
            .insert("x-omoide-contract-mode", HeaderValue::from_static("true"));
    }
    response
}

/// The settings model of `SaveSettingsRequest | AppSettings` and the
/// acknowledgement flag.
///
/// Fix F166: a body with a `settings` key is a `SaveSettingsRequest`; an
/// invalid `settings` is a 422. Python's union then fell back to
/// `AppSettings` (every field has a default, the unknown key is ignored)
/// and saved a default configuration.
fn save_payload(
    headers: &HeaderMap,
    bytes: &[u8],
) -> ApiResult<(AppSettings, bool, Option<String>)> {
    let mut checks = Checks::new();
    let body = Body::parse(headers, bytes, &mut checks)?;
    let Some(object) = body.object() else {
        checks.finish()?;
        return Err(ApiError::internal("body not validated"));
    };
    let (raw, loc, acknowledge, expected_profile) = if let Some(inner) = object.get("settings") {
        let ack = body.bool_or(&mut checks, "acknowledge_media_dir_removals", false);
        let profile = body.opt_str(&mut checks, "expected_profile");
        (inner.clone(), crate::loc!["body", "settings"], ack, profile)
    } else {
        (
            Value::Object(object.clone()),
            crate::loc!["body"],
            Some(false),
            Some(None),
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
    match (settings, acknowledge, expected_profile) {
        (Some(s), Some(a), Some(profile)) => Ok((s, a, profile)),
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

/// `POST /api/config/`: validate, persist and apply the settings of the active profile.
/// Removing media dirs that still hold media needs the acknowledgement and
/// deletes those records. New custom tags start an `auto_tag_custom` task.
pub async fn save_settings_endpoint(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    bytes: Bytes,
) -> ApiResult<Json<Value>> {
    let (incoming, acknowledge, expected_profile) = save_payload(&headers, &bytes)?;
    let update = begin_profile_update(&state).await?;
    if expected_profile.is_some_and(|profile| {
        !same_profile_path(&profile, &path_str(&state.settings().general.data_dir))
    }) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "The active profile changed after these settings were opened. Reload the page before saving.",
        ));
    }
    let dispatch = !skip_in_contract(&state, &headers);
    // Finish a started save even if the client disconnects while SQLite commits.
    tokio::spawn(async move {
        let _update = update;
        save_and_apply(&state, incoming, acknowledge, dispatch).await
    })
    .await
    .map_err(ApiError::internal)?
}

async fn save_and_apply(
    state: &Arc<AppState>,
    mut incoming: AppSettings,
    acknowledge: bool,
    dispatch: bool,
) -> ApiResult<Json<Value>> {
    let current = state.settings();
    incoming.tagging.custom_tags = sanitize_custom_tag_list(&incoming.tagging.custom_tags);
    let path = current.general.data_dir.join(CONFIG_FILE);
    let previous = match std::fs::read(&path) {
        Ok(bytes) => Some(bytes),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(config_write_error(&path, error)),
    };
    let stored = match &previous {
        Some(bytes) => {
            let text =
                std::str::from_utf8(bytes).map_err(|error| config_write_error(&path, error))?;
            parse_config_yaml(text, &path).map_err(settings_load_error)?
        }
        None => Mapping::new(),
    };
    let file = file_settings_for_save(&incoming, &current, &stored, &state.env);
    let yaml =
        omoide_config::yaml::to_string(&file).map_err(|error| config_write_error(&path, error))?;
    let effective = settings_from_mapping(file, &state.env, &current.general.data_dir)
        .map_err(settings_load_error)?;

    let removed = removed_media_dirs(&current.general, &effective.general);
    let ids = if removed.is_empty() {
        Vec::new()
    } else {
        let ids = media_ids_under_dirs(state, removed.clone()).await?;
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
        ids
    };

    let existing: HashSet<String> = sanitize_custom_tag_list(&current.tagging.custom_tags)
        .iter()
        .map(|t| t.to_lowercase())
        .collect();
    let new_tags: Vec<String> = sanitize_custom_tag_list(&effective.tagging.custom_tags)
        .into_iter()
        .filter(|tag| !existing.contains(&tag.to_lowercase()))
        .collect();
    prepare_settings_database(state, &effective).await?;
    let pool = state.pool();
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let thumb_dir = current.general.thumb_dir();
    let converted_dir = current.general.omoide_dir().join("converted");
    let mut deleted_paths = Vec::new();
    for id in ids {
        if let Some(files) = media::delete_record(
            &mut tx,
            id,
            &thumb_dir,
            &converted_dir.join(format!("{id}.mp4")),
        )
        .await?
        {
            deleted_paths.extend(files.paths);
        }
    }
    let task = if effective.tagging.auto_tagging
        && !new_tags.is_empty()
        && custom_tagging::count_media(&mut tx).await? > 0
    {
        let (row, created) = enqueue(
            &mut tx,
            TaskLaunch::new(custom_tagging::TASK_TYPE).with_arguments(json!(new_tags)),
        )
        .await?;
        created.then_some(row.id)
    } else {
        None
    };

    write_settings_file(&path, yaml.as_bytes())
        .map_err(|error| config_write_error(&path, error))?;
    if let Err(error) = tx.commit().await {
        let restored = match previous {
            Some(bytes) => write_settings_file(&path, &bytes),
            None => std::fs::remove_file(&path),
        };
        if let Err(restore_error) = restored {
            tracing::error!(
                "Commit failed: {error}. Restoring {} failed: {restore_error}",
                path.display()
            );
            return Err(config_write_error(
                &path,
                format!(
                    "Database commit failed: {error}. Previous settings could not be restored: {restore_error}"
                ),
            ));
        }
        return Err(config_write_error(&path, error));
    }
    apply_settings(state, effective, None);
    cleanup_deleted_files(deleted_paths);
    if let Some(task_id) = task.filter(|_| dispatch) {
        spawn_job(
            state,
            pool,
            task_id,
            Box::new(move |s, ctx, task_id| custom_tagging::run_queued(s, ctx, task_id, &new_tags)),
        );
    }
    Ok(Json(state.settings().to_api_json()))
}

fn config_write_error(path: &Path, error: impl std::fmt::Display) -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        format!(
            "Could not save configuration at {}. {error}",
            path.display()
        ),
    )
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
    let _lease = state.profile_gate.read().await;
    let bs = read_bootstrap(&state.env).map_err(settings_load_error)?;
    let active = path_str(&state.settings().general.data_dir);
    let mut profiles = omoide_config::profiles::list_profiles(&bs);
    for profile in &mut profiles {
        profile.name = profile_name(Path::new(&profile.path), Some(&profile.name));
        if same_profile_path(&profile.path, &active) {
            profile.path = active.clone();
        }
    }
    Ok(Json(json!({"active_path": active, "profiles": profiles})))
}

/// `GET /api/config/profile-health`: whether the active profile exists and
/// has a database and thumbnails (nothing is created).
pub async fn profile_health(State(state): State<Arc<AppState>>) -> Json<Value> {
    let _lease = state.profile_gate.read().await;
    let settings = state.settings();
    let active_path = path_str(&settings.general.data_dir);
    let active_exists = settings.general.data_dir.is_dir();
    let has_db = settings.general.database_path().is_file();
    let thumb_dir = settings.general.thumb_dir();
    let has_thumbs = std::fs::read_dir(&thumb_dir).is_ok_and(|mut d| d.next().is_some());
    Json(json!({
        "active_path": active_path,
        "active_exists": active_exists,
        "has_db": has_db,
        "has_thumbs": has_thumbs,
    }))
}

/// Exclusive against admissions and workers, including those finishing a cancellation.
/// Paused rows remain in their own database and do not prevent a switch.
pub(super) async fn begin_profile_update(
    state: &AppState,
) -> ApiResult<tokio::sync::OwnedRwLockWriteGuard<()>> {
    let busy = || {
        ApiError::new(
            StatusCode::CONFLICT,
            "Configuration changes are blocked while tasks are queued or active, or another update is in progress. Wait for it to finish and retry.",
        )
    };
    let gate = state
        .profile_gate
        .clone()
        .try_write_owned()
        .map_err(|_| busy())?;
    let mut c = state.pool().acquire().await?;
    let active: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM processingtask WHERE status IN ('pending', 'running', 'pausing'))")
        .fetch_one(&mut *c).await?;
    if active {
        return Err(busy());
    }
    Ok(gate)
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

fn profile_name(path: &Path, name: Option<&str>) -> String {
    if let Some(name) = name.map(py_strip).filter(|name| !name.is_empty()) {
        return name.to_owned();
    }
    let folder = file_name(path);
    let name = py_strip(&folder);
    if name.is_empty() {
        "Profile".to_owned()
    } else {
        name.to_owned()
    }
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
    let mut bs = read_bootstrap(&state.env).map_err(settings_load_error)?;
    let mut profiles = profiles_of(&bs);
    if !profiles
        .iter()
        .any(|p| entry_path(p).is_some_and(|path| same_profile_path(path, dest)))
    {
        profiles.push(profile_entry(name, dest));
    }
    bs.insert("profiles".into(), Yaml::Sequence(profiles));
    bs.insert("active_profile".into(), dest.into());
    write_bootstrap(&state.env, &bs)
        .map_err(|error| config_write_error(&state.env.bootstrap_file(), error))
}

async fn prepare_and_activate_profile(
    state: &Arc<AppState>,
    name: &str,
    dest: PathBuf,
) -> ApiResult<()> {
    let dest_path = path_str(&dest);
    let env = state.env.clone();
    let settings =
        tokio::task::spawn_blocking(move || omoide_config::load_profile_settings(&env, &dest))
            .await
            .map_err(ApiError::internal)?
            .map_err(settings_load_error)?;
    let pool = prepare_settings_database(state, &settings).await?;
    activate_profile(state, name, &dest_path)?;
    apply_settings(state, settings, pool);
    Ok(())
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
        (Some(p), _) if py_strip(&p).is_empty() => {
            Err(ApiError::bad_request("Choose a profile directory."))
        }
        (Some(p), Some(n)) => Ok((p, n)),
        _ => Err(ApiError::internal("body not validated")),
    }
}

/// `POST /api/config/profiles/switch` (204): prepare and activate an existing profile.
pub async fn switch_profile(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    bytes: Bytes,
) -> ApiResult<Response> {
    let (path, _) = profile_request(&headers, &bytes, false)?;
    docker_guard(&state, "Switching profiles not supported in Docker.")?;
    let _update = begin_profile_update(&state).await?;
    let dest = resolve_path_safe(&sanitize_profile_path(&expand_user(Path::new(&path))));
    if !has_profile_files(&dest) {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            format!(
                "No profile configuration or database found at {}. Reconnect the drive or select an existing profile.",
                dest.display()
            ),
        ));
    }
    let name = profile_name(&dest, None);
    prepare_and_activate_profile(&state, &name, dest).await?;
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
    let _update = begin_profile_update(&state).await?;
    let base = sanitize_profile_path(&expand_user(Path::new(&path)));
    let name = name.as_deref().map(py_strip).filter(|n| !n.is_empty());
    let base_name = file_name(&base);
    let provided_name = profile_name(&base, name);
    let dest = if let Some(name) = name.filter(|name| !base_name.eq_ignore_ascii_case(name)) {
        if name.contains(['/', '\\', ':']) || matches!(name, "." | ".." | ".omoide") {
            return Err(ApiError::bad_request(
                "Use a single folder name for the new profile.",
            ));
        }
        base.join(name)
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
    prepare_and_activate_profile(&state, &provided_name, dest).await?;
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
    let _update = begin_profile_update(&state).await?;
    let mut bs = read_bootstrap(&state.env).map_err(settings_load_error)?;
    let target = path_str(&resolve_path_safe(&expand_user(Path::new(&path))));
    if same_profile_path(&path_str(&state.settings().general.data_dir), &target)
        || active_profile(&bs).is_some_and(|active| same_profile_path(&active, &target))
    {
        return Err(ApiError::bad_request(
            "Cannot remove the active profile. Switch to another profile first.",
        ));
    }
    let profiles: Vec<Yaml> = profiles_of(&bs)
        .into_iter()
        .filter(|p| !entry_path(p).is_some_and(|path| same_profile_path(path, &target)))
        .collect();
    bs.insert("profiles".into(), Yaml::Sequence(profiles));
    write_bootstrap(&state.env, &bs)
        .map_err(|error| config_write_error(&state.env.bootstrap_file(), error))?;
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
    let _update = begin_profile_update(&state).await?;
    let p = resolve_path_safe(&sanitize_profile_path(&expand_user(Path::new(&path))));
    if !p.is_dir() {
        return Err(ApiError::bad_request(
            "Selected path does not exist or is not a directory.",
        ));
    }
    let mut bs = read_bootstrap(&state.env).map_err(settings_load_error)?;
    let mut profiles = profiles_of(&bs);
    let shown = path_str(&p);
    if !profiles
        .iter()
        .any(|e| entry_path(e).is_some_and(|path| same_profile_path(path, &shown)))
    {
        if !has_profile_files(&p) {
            if std::fs::read_dir(&p)
                .map_err(ApiError::internal)?
                .next()
                .is_some()
            {
                return Err(ApiError::bad_request(
                    "The selected directory does not contain a profile.",
                ));
            }
            omoide_config::save_settings(&AppSettings::new_profile_defaults(), &p)
                .map_err(settings_load_error)?;
        }
        let name = profile_name(&p, name.as_deref());
        profiles.push(profile_entry(&name, &shown));
        bs.insert("profiles".into(), Yaml::Sequence(profiles));
        write_bootstrap(&state.env, &bs)
            .map_err(|error| config_write_error(&state.env.bootstrap_file(), error))?;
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

    #[tokio::test(flavor = "multi_thread")]
    async fn a_cancelled_worker_keeps_its_profile_until_it_exits() {
        use omoide_db::repo::tasks;

        let directory = tempfile::tempdir().unwrap();
        let env = omoide_config::RuntimeEnv::isolated(directory.path());
        let settings = omoide_config::load_settings(&env).unwrap();
        let pool = prepare_profile_database(&settings, None).await.unwrap();
        let state = AppState::new(
            env,
            settings,
            pool.clone(),
            tokio::runtime::Handle::current(),
        );
        let mut connection = pool.acquire().await.unwrap();
        let id = tasks::create(&mut connection, "process_media")
            .await
            .unwrap();
        drop(connection);
        let (claimed, started) = tokio::sync::oneshot::channel();
        let (release, stop) = std::sync::mpsc::channel();
        spawn_job(
            &state,
            pool,
            id.clone(),
            Box::new(move |session, _, task_id| {
                let task_id = task_id.to_owned();
                let claimed_task = session.run(move |connection| {
                    Box::pin(async move { tasks::start(connection, &task_id, false).await })
                })?;
                assert!(claimed_task);
                claimed.send(()).unwrap();
                let _ = stop.recv_timeout(std::time::Duration::from_secs(5));
                Ok(())
            }),
        );
        tokio::time::timeout(std::time::Duration::from_secs(5), started)
            .await
            .unwrap()
            .unwrap();
        let response =
            crate::routes::tasks::cancel_task(State(state.clone()), axum::extract::Path(id))
                .await
                .unwrap();
        assert_eq!(response.0.status, "cancelled");
        assert!(matches!(
            begin_profile_update(&state).await,
            Err(ApiError::Http {
                status: StatusCode::CONFLICT,
                ..
            })
        ));
        release.send(()).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if begin_profile_update(&state).await.is_ok() {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }
}
