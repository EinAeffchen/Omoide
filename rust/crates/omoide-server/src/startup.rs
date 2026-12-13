//! `main.py`'s import-time setup and `lifespan`: settings and file logging,
//! then migrations, processors, model prewarming, ffmpeg, the stale-task
//! cleanup and the auto-scan job. The database must be ready before starting
//! the processors or scheduler.

use std::sync::Arc;

use omoide_config::{AppSettings, RuntimeEnv, TaggingBackend};
use omoide_db::{MigrationError, SqlitePool};
use omoide_tasks::registry::load_processors;
use omoide_tasks::scheduler::{cleanup_tasks_on_shutdown, cleanup_tasks_on_startup};

use crate::state::AppState;

/// Prepare a disposable recovery profile with no inherited settings or media paths.
/// The launcher owns the directory until the server has shut down.
pub fn load_temporary_profile(
    env: &RuntimeEnv,
) -> Result<(tempfile::TempDir, RuntimeEnv, AppSettings), String> {
    let directory = tempfile::Builder::new()
        .prefix("temporary-profile-")
        .tempdir_in(&env.config_dir)
        .map_err(|e| {
            format!(
                "Could not create a temporary profile in {}: {e}",
                env.config_dir.display()
            )
        })?;
    let mut temporary_env = RuntimeEnv::isolated(directory.path());
    temporary_env.is_binary = env.is_binary;
    temporary_env.default_static_dir = env.default_static_dir.clone();
    temporary_env.temporary_profile = true;
    let settings = omoide_config::load_settings(&temporary_env).map_err(|e| e.to_string())?;
    Ok((directory, temporary_env, settings))
}

/// Prepare the profile's database, optionally reusing its existing pool.
pub(crate) async fn prepare_profile_database(
    settings: &AppSettings,
    pool: Option<SqlitePool>,
) -> Result<SqlitePool, String> {
    let path = settings.general.database_path();
    let pool = match pool {
        Some(pool) => pool,
        None => omoide_db::connect(&path)
            .await
            .map_err(|e| format!("Could not open the profile database. {e}. Check that the profile is accessible and writable."))?,
    };
    tracing::info!("Preparing profile database at {}", path.display());
    omoide_db::prepare_database(&pool, settings.ai.clip_model_embedding_size())
        .await
        .map_err(|e| {
            let guidance = match e {
                MigrationError::UnknownRevision(_) | MigrationError::MultipleRevisions(_) => "",
                _ => ". Check that the profile is writable and has free disk space. If the error persists, open a verified backup or contact support",
            };
            format!("Could not prepare the profile database at {}. {e}{guidance}.", path.display())
        })?;
    Ok(pool)
}

pub(crate) async fn initialize_clip(
    settings: &AppSettings,
    pool: &SqlitePool,
) -> Result<(), String> {
    omoide_db::clip_index::initialize(pool, settings.ai.clip_model)
        .await
        .map_err(|e| {
            format!(
                "Could not prepare CLIP indexes at {}. {e}",
                settings.general.database_path().display()
            )
        })
}

/// Opens the database and runs the lifespan's startup stages.
pub async fn startup(env: RuntimeEnv, settings: AppSettings) -> Result<Arc<AppState>, String> {
    startup_with_contract(env, settings, false).await
}

/// The frozen contract harness deliberately uses the reference vector schema.
pub async fn startup_with_contract(
    env: RuntimeEnv,
    settings: AppSettings,
    contract: bool,
) -> Result<Arc<AppState>, String> {
    let pool = prepare_profile_database(&settings, None).await?;
    if !contract {
        initialize_clip(&settings, &pool).await?;
    }
    let index = omoide_db::clip_index::active(
        &mut *pool.acquire().await.map_err(|e| e.to_string())?,
        settings.ai.clip_model,
    )
    .await
    .map_err(|e| e.to_string())?;
    let state = AppState::new(env, settings, pool, tokio::runtime::Handle::current());
    state.set_contract_mode(contract);
    let settings = state.settings();

    tracing::info!("lifespan: loading processors...");
    *state.registry.lock() = load_processors();
    tracing::info!("lifespan: processors loaded");
    if settings.processors.image_embedding_processor_active
        && let Some((index, _)) = index
    {
        let s = settings.clone();
        let spawned = std::thread::Builder::new()
            .name("clip-prewarm".into())
            .spawn(move || {
                match omoide_ml::clip::get_index_encoder(
                    index.model,
                    &s.general.models_dir(),
                    s.processors.prefer_gpu,
                    index.id() != 0,
                ) {
                    Ok(_) => tracing::info!("CLIP encoder pre-loaded"),
                    Err(e) => tracing::warn!("CLIP pre-warm failed (will retry on first use): {e}"),
                }
            });
        if let Err(e) = spawned {
            tracing::warn!("CLIP pre-warm failed (will retry on first use): {e}");
        }
    }
    if settings.tagging.auto_tagging && settings.tagging.backend == TaggingBackend::Hybrid {
        omoide_ml::ram::models::prepare_ram_model_in_background(
            &settings.general.models_dir(),
            settings.tagging.ram_model_path.as_deref(),
        );
    }

    tracing::info!("lifespan: checking ffmpeg availability...");
    let custom = settings.general.ffmpeg_path.clone();
    let data_dir = settings.general.data_dir.clone();
    let ffmpeg = tokio::task::spawn_blocking(move || {
        omoide_media::ffmpeg::ensure_ffmpeg_available(custom.as_deref(), &data_dir)
    })
    .await
    .unwrap_or_else(|e| {
        tracing::warn!("ffmpeg availability check failed: {e}");
        None
    });
    state.set_ffmpeg(ffmpeg);
    tracing::info!("lifespan: ffmpeg availability check done");

    tracing::info!("lifespan: cleaning up stale tasks...");
    let st = state.clone();
    let cleaned = tokio::task::spawn_blocking(move || {
        let mut s = st.session()?;
        cleanup_tasks_on_startup(&mut s)
    })
    .await;
    match cleaned {
        Ok(Ok(_)) => tracing::info!("lifespan: stale task cleanup done"),
        Ok(Err(e)) => tracing::warn!("Task cleanup on startup failed: {e}"),
        Err(e) => tracing::warn!("Task cleanup on startup failed: {e}"),
    }

    tracing::info!("lifespan: configuring auto-scan job...");
    let st = state.clone();
    match tokio::task::spawn_blocking(move || st.configure_auto_scan()).await {
        Ok(()) => tracing::info!("lifespan: auto-scan job configured"),
        Err(e) => tracing::warn!("Auto-scan job setup failed: {e}"),
    }
    tracing::info!("lifespan: startup complete, serving requests");
    Ok(state)
}

/// The lifespan's shutdown stage.
pub async fn shutdown(state: Arc<AppState>) {
    let result = tokio::task::spawn_blocking(move || match state.session() {
        Ok(mut s) => cleanup_tasks_on_shutdown(&mut s),
        Err(e) => tracing::warn!("Task cleanup on shutdown failed: {e}"),
    })
    .await;
    if let Err(e) = result {
        tracing::warn!("Task cleanup on shutdown failed: {e}");
    }
}
