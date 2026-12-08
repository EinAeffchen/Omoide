//! P3-10: the stale-task cleanup, `scheduled_scan_job`'s six-hour guard and
//! the auto-scan scheduler importing media while presentation mode is on.
//!
//! Needs onnxruntime only to link: `cargo test -p omoide-tasks --features load-dynamic`.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use omoide_config::{AppSettings, MediaDirectory, VideoConversionMode};
use omoide_db::SqlitePool;
use omoide_db::repo::tasks::{self, status};
use omoide_tasks::pipeline::Followups;
use omoide_tasks::processor::Context;
use omoide_tasks::registry::Registry;
use omoide_tasks::scheduler::{
    AutoScanScheduler, Job, cleanup_tasks_on_shutdown, cleanup_tasks_on_startup, scheduled_scan_job,
};
use omoide_tasks::session::Session;
use sqlx::Row;

struct Lib {
    _dir: tempfile::TempDir,
    rt: tokio::runtime::Runtime,
    pool: SqlitePool,
    settings: AppSettings,
}

fn library() -> Lib {
    let dir = tempfile::tempdir().unwrap();
    let media: PathBuf = dir.path().join("media");
    std::fs::create_dir_all(&media).unwrap();
    image::DynamicImage::new_rgb8(64, 48)
        .save(media.join("a.png"))
        .unwrap();
    image::DynamicImage::new_rgb8(32, 32)
        .save(media.join("b.png"))
        .unwrap();
    let mut settings = AppSettings::default();
    settings.general.data_dir = dir.path().join("data");
    settings.general.media_dirs = vec![MediaDirectory {
        path: media,
        read_only: false,
    }];
    settings.general.presentation_mode = true;
    settings.general.enable_people = false;
    settings.processors.face_processor_active = false;
    settings.processors.image_embedding_processor_active = false;
    settings.tagging.auto_tagging = false;
    settings.video.auto_convert = VideoConversionMode::Off;
    settings.scan.file_settle_seconds = 0;
    settings.scan.auto_scan = true;
    std::fs::create_dir_all(settings.general.thumb_dir()).unwrap();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let pool = rt
        .block_on(omoide_db::connect(&settings.general.database_path()))
        .unwrap();
    rt.block_on(omoide_db::prepare_database(&pool, 512))
        .unwrap();
    Lib {
        _dir: dir,
        rt,
        pool,
        settings,
    }
}

impl Lib {
    fn ctx(&self) -> Context {
        Context {
            settings: Arc::new(self.settings.clone()),
            ffmpeg: None,
        }
    }

    fn task(&self, task_type: &str) -> String {
        self.rt.block_on(async {
            let mut c = self.pool.acquire().await.unwrap();
            tasks::create(&mut c, task_type).await.unwrap()
        })
    }

    fn exec(&self, sql: &str) {
        self.rt
            .block_on(sqlx::query(sqlx::AssertSqlSafe(sql.to_string())).execute(&self.pool))
            .unwrap();
    }

    /// `(id, task_type, status, finished_at is set)` in creation order.
    fn tasks(&self) -> Vec<(String, String, String, bool)> {
        self.rt
            .block_on(
                sqlx::query(
                    "SELECT id, task_type, status, finished_at FROM processingtask \
                     ORDER BY created_at, rowid",
                )
                .fetch_all(&self.pool),
            )
            .unwrap()
            .iter()
            .map(|r| {
                (
                    r.get(0),
                    r.get(1),
                    r.get(2),
                    r.get::<Option<String>, _>(3).is_some(),
                )
            })
            .collect()
    }

    fn media_count(&self) -> i64 {
        self.rt
            .block_on(sqlx::query_scalar("SELECT COUNT(*) FROM media").fetch_one(&self.pool))
            .unwrap()
    }

    /// Runs `f` with a session on a worker thread.
    fn with_session<T: Send>(&self, f: impl FnOnce(&mut Session) -> T + Send) -> T {
        let mut s = Session::open(self.rt.handle().clone(), self.pool.clone()).unwrap();
        std::thread::scope(|scope| scope.spawn(|| f(&mut s)).join().unwrap())
    }
}

#[test]
fn stale_tasks_cleaned_up() {
    let lib = library();
    let running = lib.task("scan");
    let pending = lib.task("process_media");
    let done = lib.task("export");
    lib.exec(&format!(
        "UPDATE processingtask SET status = 'running' WHERE id = '{running}'"
    ));
    lib.exec(&format!(
        "UPDATE processingtask SET status = 'completed' WHERE id = '{done}'"
    ));
    let counts = lib.with_session(cleanup_tasks_on_startup).unwrap();
    assert_eq!(counts, (1, 1));
    let rows = lib.tasks();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|r| r.0 != pending), "pending deleted");
    assert_eq!(rows[0].2, status::CANCELLED);
    assert!(rows[0].3, "cancelled task has a finish time");
    assert_eq!((rows[1].2.as_str(), rows[1].3), (status::COMPLETED, false));

    // shutdown does the same and never fails loudly
    lib.task("scan");
    lib.with_session(cleanup_tasks_on_shutdown);
    assert_eq!(lib.tasks().len(), 2);
}

#[test]
fn scheduled_job_skips_while_a_recent_task_is_open() {
    let lib = library();
    let ctx = lib.ctx();
    let registry = Registry::new();
    let open = lib.task("scan");
    let ran = lib.with_session(|s| scheduled_scan_job(s, &ctx, &registry, Followups::ported()));
    assert_eq!(ran, None);
    assert_eq!(lib.tasks().len(), 1);
    assert_eq!(lib.media_count(), 0);

    // an open task older than six hours no longer blocks the run
    lib.exec(&format!(
        "UPDATE processingtask SET created_at = datetime('now', '-7 hours') \
         WHERE id = '{open}'"
    ));
    let ran = lib.with_session(|s| scheduled_scan_job(s, &ctx, &registry, Followups::ported()));
    assert!(ran.is_some());
    let types: Vec<_> = lib.tasks().into_iter().map(|t| (t.1, t.2)).collect();
    assert_eq!(
        types,
        vec![
            ("scan".into(), status::PENDING.into()),
            ("clean_missing_files".into(), status::COMPLETED.into()),
            ("scan".into(), status::COMPLETED.into()),
            ("process_media".into(), status::COMPLETED.into()),
        ]
    );
    assert_eq!(lib.media_count(), 2);
}

/// The P3-10 acceptance: auto-scan imports while presentation mode is on.
#[test]
fn auto_scan_imports_in_presentation_mode() {
    let lib = Arc::new(library());
    assert!(lib.settings.general.presentation_mode);
    let registry = Arc::new(Registry::new());
    let job_lib = lib.clone();
    let job: Job = Arc::new(move || {
        let ctx = job_lib.ctx();
        let mut s = Session::open(job_lib.rt.handle().clone(), job_lib.pool.clone()).unwrap();
        scheduled_scan_job(&mut s, &ctx, &registry, Followups::ported());
    });
    let scheduler = AutoScanScheduler::new(job);
    let mut scan = lib.settings.scan.clone();
    scheduler.configure(&scan);
    assert!(scheduler.is_scheduled());
    // a 15-minute interval would not fire here; shorten it
    scheduler.set_interval(Some(Duration::from_millis(100)));
    let start = Instant::now();
    while lib.media_count() < 2 && start.elapsed() < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(lib.media_count(), 2);

    scan.auto_scan = false;
    scheduler.configure(&scan);
    assert!(!scheduler.is_scheduled());
    let start = Instant::now();
    while scheduler.is_running() && start.elapsed() < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(scheduler);
    assert!(
        lib.tasks()
            .iter()
            .any(|t| t.1 == "scan" && t.2 == status::COMPLETED)
    );
}
