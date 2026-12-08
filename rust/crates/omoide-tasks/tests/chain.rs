//! Scan, cleanup and the task chain on a small synthetic library (no
//! models, no ffmpeg): the chain's task rows, missing-file handling and
//! the fixes F113 (cancel while waiting for the lock), F114 (grace period)
//! and F115 (skipped cleanup task). Python parity on real media is the
//! parity crate's `scan` test.
//!
//! Needs onnxruntime only to link: `cargo test -p omoide-tasks --features load-dynamic`.

use std::path::PathBuf;
use std::sync::Arc;

use omoide_config::{AppSettings, MediaDirectory};
use omoide_db::SqlitePool;
use omoide_db::repo::tasks::{self, status};
use omoide_tasks::concurrency::heavy_writer;
use omoide_tasks::maintenance::clean_missing_files;
use omoide_tasks::pipeline::{Followups, run_cleanup_and_chain};
use omoide_tasks::processor::Context;
use omoide_tasks::registry::Registry;
use omoide_tasks::scan::run_scan;
use omoide_tasks::session::Session;
use sqlx::Row;

struct Lib {
    _dir: tempfile::TempDir,
    media: PathBuf,
    rt: tokio::runtime::Runtime,
    pool: SqlitePool,
    settings: AppSettings,
}

fn library() -> Lib {
    let dir = tempfile::tempdir().unwrap();
    let media = dir.path().join("media");
    std::fs::create_dir_all(media.join("sub")).unwrap();
    std::fs::create_dir_all(media.join(".hidden")).unwrap();
    image::DynamicImage::new_rgb8(64, 48)
        .save(media.join("a.png"))
        .unwrap();
    image::DynamicImage::new_luma8(40, 40)
        .save(media.join("sub/b.png"))
        .unwrap();
    image::DynamicImage::new_rgb8(8, 8)
        .save(media.join(".hidden/c.png"))
        .unwrap();
    std::fs::write(media.join("notes.txt"), "x").unwrap();
    let mut settings = AppSettings::default();
    settings.general.data_dir = dir.path().join("data");
    settings.general.media_dirs = vec![MediaDirectory {
        path: media.clone(),
        read_only: false,
    }];
    settings.processors.face_processor_active = false;
    settings.processors.image_embedding_processor_active = false;
    settings.tagging.auto_tagging = false;
    settings.scan.file_settle_seconds = 0;
    settings.scan.auto_clean_on_scan = false;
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
        media,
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

    fn row(&self, id: &str) -> tasks::TaskRow {
        self.rt.block_on(async {
            let mut c = self.pool.acquire().await.unwrap();
            tasks::get(&mut c, id).await.unwrap().unwrap()
        })
    }

    fn all_tasks(&self) -> Vec<(String, String, i64, i64)> {
        self.rt.block_on(async {
            sqlx::query(
                "SELECT task_type, status, total, processed FROM processingtask ORDER BY rowid",
            )
            .fetch_all(&self.pool)
            .await
            .unwrap()
            .iter()
            .map(|r| (r.get(0), r.get(1), r.get(2), r.get(3)))
            .collect()
        })
    }

    /// filename, thumbnail set, blur scored, missing, xmp_state
    fn media(&self) -> Vec<(String, bool, bool, bool, Option<String>)> {
        self.rt.block_on(async {
            sqlx::query(
                "SELECT filename, thumbnail_path IS NOT NULL, laplacian_score IS NOT NULL, \
                 missing_since IS NOT NULL, xmp_state FROM media ORDER BY id",
            )
            .fetch_all(&self.pool)
            .await
            .unwrap()
            .iter()
            .map(|r| (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4)))
            .collect()
        })
    }

    fn exec(&self, sql: &str) {
        self.rt
            .block_on(sqlx::query(sqlx::AssertSqlSafe(sql.to_string())).execute(&self.pool))
            .unwrap();
    }

    /// Runs `f` with a session on a worker thread.
    fn with_session<T: Send>(&self, f: impl FnOnce(&mut Session) -> T + Send) -> T {
        let mut s = Session::open(self.rt.handle().clone(), self.pool.clone()).unwrap();
        std::thread::scope(|scope| scope.spawn(|| f(&mut s)).join().unwrap())
    }
}

#[test]
fn chain_scans_and_processes() {
    let lib = library();
    let registry = Registry::new();
    let ctx = lib.ctx();
    let task = lib.task("clean_missing_files");
    lib.with_session(|s| {
        run_cleanup_and_chain(s, &ctx, &registry, Followups::default(), &task).unwrap()
    });
    // F115: the skipped cleanup is completed, not left pending
    assert_eq!(
        lib.all_tasks(),
        vec![
            ("clean_missing_files".into(), status::COMPLETED.into(), 0, 0),
            ("scan".into(), status::COMPLETED.into(), 2, 2),
            ("process_media".into(), status::COMPLETED.into(), 2, 2),
        ]
    );
    // the hidden folder and the text file are skipped; xmp_state is JSON null
    let null = Some("null".to_string());
    assert_eq!(
        lib.media(),
        vec![
            ("a.png".into(), true, true, false, null.clone()),
            ("b.png".into(), true, true, false, null),
        ]
    );

    // a second scan finds nothing new
    let again = lib.task("scan");
    lib.with_session(|s| run_scan(s, &ctx, &again).unwrap());
    let t = lib.row(&again);
    assert_eq!(
        (t.status.as_str(), t.total, t.processed),
        (status::COMPLETED, 0, 0)
    );
}

#[test]
fn cleanup_flags_recovers_and_deletes() {
    let mut lib = library();
    let ctx = lib.ctx();
    let scan = lib.task("scan");
    lib.with_session(|s| run_scan(s, &ctx, &scan).unwrap());
    let (a, parked) = (lib.media.join("a.png"), lib.media.join("../a.png"));
    std::fs::rename(&a, &parked).unwrap();

    let clean = lib.task("clean_missing_files");
    let counts = lib
        .with_session(|s| clean_missing_files(s, &ctx, &clean))
        .unwrap()
        .unwrap();
    assert_eq!((counts.processed, counts.flagged), (2, 1));
    assert!(lib.media()[0].3, "a.png flagged missing");

    // found again by a scan
    std::fs::rename(&parked, &a).unwrap();
    let rescan = lib.task("scan");
    lib.with_session(|s| run_scan(s, &ctx, &rescan).unwrap());
    assert!(!lib.media()[0].3, "a.png recovered");

    // F114: a stored missing time past the grace period deletes the media
    std::fs::rename(&a, &parked).unwrap();
    lib.exec(
        "UPDATE media SET missing_since = '2020-01-01 00:00:00.000000' WHERE filename = 'a.png'",
    );
    lib.settings.scan.auto_cleanup_without_review = true;
    lib.settings.scan.auto_cleanup_grace_hours = 1;
    let ctx = lib.ctx();
    let clean = lib.task("clean_missing_files");
    let counts = lib
        .with_session(|s| clean_missing_files(s, &ctx, &clean))
        .unwrap()
        .unwrap();
    assert_eq!(counts.auto_deleted, 1);
    assert_eq!(lib.media().len(), 1);
    assert_eq!(lib.row(&clean).status, status::COMPLETED);
}

#[test]
fn scan_cancelled_while_waiting_for_the_lock() {
    let lib = library();
    let ctx = lib.ctx();
    let task = lib.task("scan");
    let guard = heavy_writer("test", || false).unwrap();
    std::thread::scope(|scope| {
        let worker = scope.spawn(|| lib.with_session(|s| run_scan(s, &ctx, &task).unwrap()));
        // the scan has counted its files once it waits for the lock
        while lib.row(&task).total != 2 {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        lib.exec(&format!(
            "UPDATE processingtask SET status = 'cancelled' WHERE id = '{task}'"
        ));
        worker.join().unwrap();
    });
    drop(guard);
    // F113: nothing imported without the lock
    assert_eq!(lib.row(&task).status, status::CANCELLED);
    assert!(lib.media().is_empty());
}
