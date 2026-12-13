//! The server's shared state: Python's module-level `settings`, the DB
//! engine, the processor registry, the ffmpeg location and the scheduler.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, RwLock, Weak};

use omoide_config::{AppSettings, RuntimeEnv};
use omoide_db::SqlitePool;
use omoide_tasks::pipeline::Followups;
use omoide_tasks::processor::Context;
use omoide_tasks::registry::Registry;
use omoide_tasks::scheduler::{AutoScanScheduler, Job, scheduled_scan_job};
use omoide_tasks::session::Session;
use tokio::{runtime::Handle, sync::RwLock as AsyncRwLock};

/// The desktop event loop owns native dialogs; the HTTP worker only awaits
/// its reply. Server/Docker builds never depend on a windowing toolkit.
pub type DirectoryPicker =
    dyn Fn() -> tokio::sync::oneshot::Receiver<Result<String, String>> + Send + Sync;

/// `OMOIDE_VERSION` when explicitly set, otherwise the Cargo crate version.
pub fn app_version() -> String {
    std::env::var("OMOIDE_VERSION")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string())
}

struct ProfileRuntime {
    context: Context,
    pool: SqlitePool,
    generation: u64,
}

pub struct AppState {
    pub env: RuntimeEnv,
    profile: RwLock<ProfileRuntime>,
    pub(crate) profile_gate: Arc<AsyncRwLock<()>>,
    pub registry: Arc<Registry>,
    pub version: String,
    /// The runtime tasks drive the async repositories through.
    pub rt: Handle,
    /// `/static` is mounted once at startup with the then-current
    /// `static_dir` (Starlette's `StaticFiles`); the SPA fallback reads the
    /// live setting.
    pub static_dir: PathBuf,
    scheduler: OnceLock<AutoScanScheduler>,
    contract_mode: AtomicBool,
    pub directory_picker: OnceLock<Arc<DirectoryPicker>>,
    pub directory_picker_gate: tokio::sync::Semaphore,
    pub preview_gate: tokio::sync::Semaphore,
    /// `app/api/search.py`'s person name cache.
    pub person_names: crate::person_names::PersonNames,
}

impl AppState {
    pub fn new(
        env: RuntimeEnv,
        settings: AppSettings,
        pool: SqlitePool,
        rt: Handle,
    ) -> Arc<AppState> {
        let static_dir = settings.general.static_dir.clone();
        Arc::new(AppState {
            env,
            profile: RwLock::new(ProfileRuntime {
                context: Context {
                    settings: Arc::new(settings),
                    ffmpeg: None,
                },
                pool,
                generation: 0,
            }),
            profile_gate: Arc::new(AsyncRwLock::new(())),
            registry: Arc::new(Registry::new()),
            version: app_version(),
            rt,
            static_dir,
            scheduler: OnceLock::new(),
            contract_mode: AtomicBool::new(false),
            directory_picker: OnceLock::new(),
            directory_picker_gate: tokio::sync::Semaphore::new(1),
            preview_gate: tokio::sync::Semaphore::new(1),
            person_names: Default::default(),
        })
    }

    /// The current settings (a snapshot; reloads swap the whole value).
    pub fn settings(&self) -> Arc<AppSettings> {
        self.profile
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .context
            .settings
            .clone()
    }

    pub fn set_settings(&self, settings: AppSettings) {
        self.apply_profile(settings, None, None);
    }

    pub fn pool(&self) -> SqlitePool {
        self.profile
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .pool
            .clone()
    }

    pub(crate) fn apply_profile(
        &self,
        settings: AppSettings,
        pool: Option<SqlitePool>,
        ffmpeg: Option<Option<PathBuf>>,
    ) {
        let switched = pool.is_some();
        let mut profile = self.profile.write().unwrap_or_else(|e| e.into_inner());
        profile.context.settings = Arc::new(settings);
        profile.generation += 1;
        if let Some(ffmpeg) = ffmpeg {
            profile.context.ffmpeg = ffmpeg;
        }
        if let Some(pool) = pool {
            profile.pool = pool;
        }
        drop(profile);
        if switched {
            self.person_names.invalidate();
        }
    }

    pub(crate) fn profile_generation(&self) -> u64 {
        self.profile
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .generation
    }

    pub(crate) fn profile_snapshot(&self) -> (SqlitePool, Context) {
        let profile = self.profile.read().unwrap_or_else(|e| e.into_inner());
        (profile.pool.clone(), profile.context.clone())
    }

    pub fn ffmpeg(&self) -> Option<PathBuf> {
        self.profile
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .context
            .ffmpeg
            .clone()
    }

    pub fn set_ffmpeg(&self, path: Option<PathBuf>) {
        self.profile
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .context
            .ffmpeg = path;
    }

    /// What a task gets: the current settings and ffmpeg.
    pub fn context(&self) -> Context {
        self.profile
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .context
            .clone()
    }

    /// A task session; blocking threads only.
    pub fn session(&self) -> sqlx::Result<Session> {
        Session::open(self.rt.clone(), self.pool())
    }

    /// `configure_auto_scan_job()` with the current settings. The scheduler
    /// is created on first use; its job holds the state weakly.
    pub fn configure_auto_scan(self: &Arc<Self>) {
        if self.env.temporary_profile {
            return;
        }
        let scheduler = self.scheduler.get_or_init(|| {
            let weak: Weak<AppState> = Arc::downgrade(self);
            let job: Job = Arc::new(move || {
                let Some(state) = weak.upgrade() else { return };
                let Ok(_lease) = state.profile_gate.try_read() else {
                    return;
                };
                let (pool, ctx) = state.profile_snapshot();
                if !ctx.settings.scan.auto_scan {
                    return;
                }
                let mut s = match Session::open(state.rt.clone(), pool) {
                    Ok(s) => s,
                    Err(e) => {
                        tracing::error!("Job \"scheduled_scan_job\" raised an exception: {e}");
                        return;
                    }
                };
                scheduled_scan_job(&mut s, &ctx, &state.registry, Followups::ported());
            });
            AutoScanScheduler::new(job)
        });
        scheduler.configure(&self.settings().scan);
    }

    /// `--contract`: task launches follow the request header
    /// `X-Omoide-Contract-Tasks: skip|run` (rust/tools/contract), so a replay
    /// can record a launch without running the task, like `record_api.py`.
    pub fn contract_mode(&self) -> bool {
        self.contract_mode.load(Ordering::Relaxed)
    }

    pub fn set_contract_mode(&self, on: bool) {
        self.contract_mode.store(on, Ordering::Relaxed);
    }

    pub fn scheduler(&self) -> Option<&AutoScanScheduler> {
        self.scheduler.get()
    }
}
