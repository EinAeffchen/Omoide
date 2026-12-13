//! `process_media` loop behavior on a small synthetic library (EXIF and
//! blur only, so no models): error paths, missing files, cancellation and
//! the heavy-write lock. Python parity on real media is the parity crate's
//! `processing` test.
//!
//! Needs onnxruntime only to link: `cargo test -p omoide-tasks --features load-dynamic`.

use std::path::Path;
use std::sync::Arc;

use omoide_config::AppSettings;
use omoide_db::SqlitePool;
use omoide_db::repo::tasks::{self, status};
use omoide_tasks::concurrency::heavy_writer;
use omoide_tasks::media_processing::run_media_processing;
use omoide_tasks::processor::Context;
use omoide_tasks::registry::Registry;
use omoide_tasks::session::Session;
use sqlx::Row;

use omoide_db::repo::processor_runs;
use omoide_tasks::media_processing::run_saved_processor;
use omoide_tasks::processor::{MediaProcessor, ProcessorError, Scenes};
use std::sync::Mutex;

/// filename, extracted_scenes, laplacian_score, processing_error, missing, EXIF rows
type MediaState = (String, bool, Option<f64>, Option<String>, bool, i64);

struct Lib {
    dir: tempfile::TempDir,
    rt: tokio::runtime::Runtime,
    pool: SqlitePool,
    ctx: Context,
}

fn library() -> Lib {
    let dir = tempfile::tempdir().unwrap();
    let mut settings = AppSettings::default();
    settings.general.data_dir = dir.path().to_path_buf();
    settings.processors.face_processor_active = false;
    settings.processors.image_embedding_processor_active = false;
    settings.tagging.auto_tagging = false;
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
    let media = dir.path().join("media");
    std::fs::create_dir_all(&media).unwrap();
    let files = [
        ("a.png", Some(image::DynamicImage::new_rgb8(64, 48))),
        ("b.png", Some(image::DynamicImage::new_luma8(40, 40))),
        ("junk.jpg", None),
        ("gone.jpg", None),
    ];
    for (i, (name, img)) in files.iter().enumerate() {
        let path = media.join(name);
        match img {
            Some(img) => img.save(&path).unwrap(),
            None if *name == "junk.jpg" => std::fs::write(&path, b"not an image at all").unwrap(),
            None => {}
        }
        rt.block_on(
            sqlx::query(
                "INSERT INTO media (id, path, filename, size, views, inserted_at, created_at, faces_extracted, \
                 embeddings_created, ran_auto_tagging, extracted_scenes, is_favorite, missing_confirmed) \
                 VALUES (?, ?, ?, 1, 0, '2026-01-01 00:00:00.000000', '2026-01-01 00:00:00.000000', 0, 0, 0, 0, 0, 0)",
            )
            .bind(i as i64 + 1)
            .bind(path.to_string_lossy().into_owned())
            .bind(*name)
            .execute(&pool),
        )
        .unwrap();
    }
    Lib {
        dir,
        rt,
        pool,
        ctx: Context {
            settings: Arc::new(settings),
            ffmpeg: None,
        },
    }
}

impl Lib {
    fn task(&self) -> String {
        self.rt.block_on(async {
            let mut c = self.pool.acquire().await.unwrap();
            tasks::create(&mut c, "process_media").await.unwrap()
        })
    }

    fn row(&self, id: &str) -> tasks::TaskRow {
        self.rt.block_on(async {
            let mut c = self.pool.acquire().await.unwrap();
            tasks::get(&mut c, id).await.unwrap().unwrap()
        })
    }

    fn set_status(&self, id: &str, st: &str) {
        self.rt.block_on(async {
            let mut c = self.pool.acquire().await.unwrap();
            tasks::set_status(&mut c, id, st).await.unwrap()
        })
    }

    fn run(&self, registry: &Registry, task: &str) {
        let mut s = Session::open(self.rt.handle().clone(), self.pool.clone()).unwrap();
        std::thread::scope(|scope| {
            scope.spawn(|| run_media_processing(&mut s, &self.ctx, registry, task));
        });
    }

    fn media(&self) -> Vec<MediaState> {
        self.rt.block_on(async {
            sqlx::query(
                "SELECT m.filename, m.extracted_scenes, m.laplacian_score, m.processing_error, \
                 m.missing_since IS NOT NULL AS missing, \
                 (SELECT count(*) FROM exifdata e WHERE e.media_id = m.id) AS exif_rows \
                 FROM media m ORDER BY m.id",
            )
            .fetch_all(&self.pool)
            .await
            .unwrap()
            .into_iter()
            .map(|r| {
                (
                    r.get("filename"),
                    r.get("extracted_scenes"),
                    r.get("laplacian_score"),
                    r.get("processing_error"),
                    r.get("missing"),
                    r.get("exif_rows"),
                )
            })
            .collect()
        })
    }
}

#[test]
fn processes_and_records_failures() {
    let lib = library();
    let registry = Registry::new();
    let task = lib.task();
    lib.run(&registry, &task);
    let t = lib.row(&task);
    assert_eq!(
        (t.status.as_str(), t.processed, t.total),
        (status::COMPLETED, 3, 3)
    );
    assert!(t.started_at.is_some() && t.finished_at.is_some());
    let m = lib.media();
    // photos: scenes extracted, blur scored, an EXIF (marker) row
    assert!(
        m[0].1 && m[0].2.is_some() && m[0].3.is_none() && m[0].5 == 1,
        "{:?}",
        m[0]
    );
    assert!(m[1].1 && m[1].2.is_some() && m[1].5 == 1, "{:?}", m[1]);
    // not an image: error recorded, all processors marked done
    assert_eq!(
        m[2].3.as_deref(),
        Some("Unrecognized image format: PIL could not identify this file.")
    );
    assert_eq!((m[2].2, m[2].5), (Some(-1.0), 0));
    // missing file: marked, not processed
    assert!(m[3].4 && !m[3].1 && m[3].3.is_none(), "{:?}", m[3]);
    assert!(omoide_tasks::state::get_task_progress(&task).is_none());

    // nothing left: a second run completes with nothing to do
    let again = lib.task();
    lib.run(&registry, &again);
    let t = lib.row(&again);
    assert_eq!(
        (t.status.as_str(), t.processed, t.total),
        (status::COMPLETED, 0, 0)
    );
    drop(lib.dir);
}

#[test]
fn cancelled_before_the_first_batch() {
    let lib = library();
    let registry = Registry::new();
    let task = lib.task();
    // the API cancels while the task waits for the heavy-write lock
    let guard = heavy_writer("test", || false).unwrap();
    std::thread::scope(|scope| {
        let worker = scope.spawn(|| lib.run(&registry, &task));
        while lib.row(&task).status != status::RUNNING {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        lib.set_status(&task, status::CANCELLED);
        worker.join().unwrap();
    });
    drop(guard);
    let t = lib.row(&task);
    assert_eq!((t.status.as_str(), t.processed), (status::CANCELLED, 0));
    assert!(t.finished_at.is_some());
    assert!(lib.media().iter().all(|m| !m.1), "nothing processed");

    assert!(Path::new(&lib.ctx.settings.general.thumb_dir()).is_dir());
}

struct CheckpointProcessor {
    seen: Arc<Mutex<Vec<i64>>>,
    stop_at: usize,
    stop_status: &'static str,
    task_id: String,
    active: bool,
}

impl MediaProcessor for CheckpointProcessor {
    fn name(&self) -> &'static str {
        "blur"
    }
    fn order(&self) -> i32 {
        5
    }
    fn active(&self) -> bool {
        self.active
    }
    fn set_active(&mut self, value: bool) {
        self.active = value;
    }
    fn load_model(&mut self, _: &Context, _: &mut Session) -> Result<(), ProcessorError> {
        self.active = true;
        Ok(())
    }
    fn pending_condition(&self) -> Option<&'static str> {
        Some("media.laplacian_score IS NULL")
    }
    fn reset_for_media(
        &mut self,
        _: &Context,
        m: &mut omoide_db::repo::media::MediaRow,
        _: &mut Session,
    ) -> Result<(), ProcessorError> {
        m.laplacian_score = None;
        Ok(())
    }
    fn process(
        &mut self,
        _: &Context,
        m: &mut omoide_db::repo::media::MediaRow,
        s: &mut Session,
        _: &Scenes,
    ) -> Result<bool, ProcessorError> {
        assert!(
            m.laplacian_score.is_none(),
            "force must reset each queued item"
        );
        let count = {
            let mut seen = self.seen.lock().unwrap();
            seen.push(m.id);
            seen.len()
        };
        m.laplacian_score = Some(m.id as f64);
        if count == self.stop_at {
            let id = self.task_id.clone();
            let status = self.stop_status;
            s.run(move |c| Box::pin(async move { tasks::set_status(c, &id, status).await }))?;
        }
        Ok(true)
    }
}

fn saved_task(lib: &Lib) -> String {
    lib.rt.block_on(async {
        let mut c = lib.pool.acquire().await.unwrap();
        processor_runs::ensure(&mut c).await.unwrap();
        let id = tasks::create(&mut c, "run_processor").await.unwrap();
        processor_runs::create(&mut c, &id, "blur", true)
            .await
            .unwrap();
        id
    })
}

fn saved_registry(id: &str, seen: Arc<Mutex<Vec<i64>>>, pause_at: usize) -> Registry {
    let registry = Registry::new();
    registry.lock().push(Box::new(CheckpointProcessor {
        seen,
        stop_at: pause_at,
        stop_status: status::PAUSING,
        task_id: id.into(),
        active: false,
    }));
    registry
}

#[test]
fn ordinary_cancel_preserves_processed_images_and_retry_only_processes_remaining_work() {
    let lib = library();
    lib.rt
        .block_on(sqlx::query("DELETE FROM media WHERE id > 2").execute(&lib.pool))
        .unwrap();
    let cancelled_before_start = lib.task();
    lib.set_status(&cancelled_before_start, status::CANCELLED);
    lib.run(&Registry::new(), &cancelled_before_start);
    let row = lib.row(&cancelled_before_start);
    assert_eq!(
        (row.status.as_str(), row.processed, row.started_at),
        (status::CANCELLED, 0, None)
    );
    assert!(lib.media().iter().all(|media| media.2.is_none()));

    let id = lib.task();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let registry = Registry::new();
    registry.lock().push(Box::new(CheckpointProcessor {
        seen: seen.clone(),
        stop_at: 1,
        stop_status: status::CANCELLED,
        task_id: id.clone(),
        active: false,
    }));
    lib.run(&registry, &id);
    let cancelled = lib.row(&id);
    assert_eq!(
        (cancelled.status.as_str(), cancelled.processed),
        (status::CANCELLED, 1)
    );
    let processed = seen.lock().unwrap()[0];
    assert_eq!(
        lib.media()[processed as usize - 1].2,
        Some(processed as f64)
    );
    lib.run(&registry, &id);
    assert_eq!(lib.row(&id), cancelled);

    let next = lib.task();
    lib.run(&registry, &next);
    let next = lib.row(&next);
    assert_eq!(
        (next.status.as_str(), next.processed),
        (status::COMPLETED, 1)
    );
    assert_eq!(*seen.lock().unwrap(), [processed, 3 - processed]);
    assert_eq!(
        lib.media().iter().map(|media| media.2).collect::<Vec<_>>(),
        [Some(1.0), Some(2.0)]
    );
}

fn run_saved(lib: &Lib, registry: &Registry, id: &str) {
    let mut s = Session::open(lib.rt.handle().clone(), lib.pool.clone()).unwrap();
    run_saved_processor(&mut s, &lib.ctx, registry, id).unwrap();
}

#[test]
fn forced_run_resumes_after_restart_without_repeating_completed_or_adding_new_media() {
    let lib = library();
    lib.rt
        .block_on(sqlx::query("DELETE FROM media").execute(&lib.pool))
        .unwrap();
    for id in 1..=205 {
        let path = lib.dir.path().join(format!("photo-{id}.png"));
        image::DynamicImage::new_rgb8(8, 8).save(&path).unwrap();
        lib.rt.block_on(sqlx::query("INSERT INTO media (id, path, filename, size, views, inserted_at, created_at, faces_extracted, embeddings_created, ran_auto_tagging, extracted_scenes, is_favorite, missing_confirmed, laplacian_score) VALUES (?, ?, 'photo.png', 1, 0, '2026-01-01', '2026-01-01', 1, 1, 1, 1, 0, 0, 999)")
            .bind(id).bind(path.to_string_lossy().into_owned()).execute(&lib.pool)).unwrap();
    }
    let id = saved_task(&lib);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let registry = saved_registry(&id, seen.clone(), 101);
    run_saved(&lib, &registry, &id);
    let row = lib.row(&id);
    assert_eq!(
        (row.status.as_str(), row.processed, row.total),
        (status::PAUSED, 101, 205)
    );
    assert!(row.finished_at.is_none());
    let original_start = row.started_at;
    // Simulate shutdown/startup with outstanding pending/running work and a
    // fresh processor registry. Recovery must retain counts and remaining IDs.
    lib.set_status(&id, status::RUNNING);
    lib.rt.block_on(async {
        let mut c = lib.pool.acquire().await.unwrap();
        tasks::cleanup_stale(&mut c).await.unwrap();
        sqlx::query("DELETE FROM media WHERE id IN (1, 150)").execute(&mut *c).await.unwrap();
        sqlx::query("INSERT INTO media (id, path, filename, size, views, inserted_at, created_at, faces_extracted, embeddings_created, ran_auto_tagging, extracted_scenes, is_favorite, missing_confirmed) VALUES (206, 'new.png', 'new.png', 1, 0, '2026-01-01', '2026-01-01', 0, 0, 0, 0, 0, 0)")
            .execute(&mut *c).await.unwrap();
    });
    std::fs::remove_file(lib.dir.path().join("photo-151.png")).unwrap();
    assert_eq!(lib.row(&id).status, status::PAUSED);
    // Stale dispatch while paused is a no-op.
    run_saved(&lib, &registry, &id);
    assert_eq!(seen.lock().unwrap().len(), 101);
    lib.set_status(&id, status::PENDING);
    let fresh_registry = saved_registry(&id, seen.clone(), usize::MAX);
    run_saved(&lib, &fresh_registry, &id);
    let row = lib.row(&id);
    assert_eq!(
        (row.status.as_str(), row.processed, row.total),
        (status::COMPLETED, 205, 205)
    );
    assert_eq!(row.started_at, original_start);
    assert!(row.finished_at.is_some());
    assert_eq!(
        *seen.lock().unwrap(),
        (1..=205)
            .filter(|v| *v != 150 && *v != 151)
            .collect::<Vec<_>>()
    );
    assert_eq!(
        lib.rt
            .block_on(
                sqlx::query_scalar::<_, i64>("SELECT count(*) FROM processor_run_item")
                    .fetch_one(&lib.pool)
            )
            .unwrap(),
        0
    );
}

#[test]
fn saved_run_pauses_while_waiting_for_writer_and_can_resume() {
    let lib = library();
    let id = saved_task(&lib);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let registry = saved_registry(&id, seen.clone(), usize::MAX);
    let guard = heavy_writer("pause-test", || false).unwrap();
    std::thread::scope(|scope| {
        let worker = scope.spawn(|| run_saved(&lib, &registry, &id));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while lib.row(&id).status != status::RUNNING {
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
        lib.set_status(&id, status::PAUSING);
        worker.join().unwrap();
    });
    drop(guard);
    assert_eq!(lib.row(&id).status, status::PAUSED);
    assert!(seen.lock().unwrap().is_empty());
    // Cancelled/paused runs are not restarted by an already queued worker.
    lib.set_status(&id, status::CANCELLED);
    run_saved(&lib, &registry, &id);
    assert!(seen.lock().unwrap().is_empty());
}

#[test]
fn saved_run_errors_preserve_the_queue_and_never_revive_cancelled_work() {
    let lib = library();
    let id = saved_task(&lib);
    let mut s = Session::open(lib.rt.handle().clone(), lib.pool.clone()).unwrap();
    let task_id = id.clone();
    s.tx(move |c| Box::pin(async move { processor_runs::initialize(c, &task_id, None).await }))
        .unwrap();
    lib.set_status(&id, status::PAUSING);
    omoide_tasks::pipeline::mark_crashed(
        &mut s,
        &id,
        &omoide_tasks::media_processing::TaskError::Failed("test failure".into()),
    );
    assert_eq!(lib.row(&id).status, status::PAUSED);
    assert_eq!(
        lib.rt
            .block_on(
                sqlx::query_scalar::<_, i64>("SELECT count(*) FROM processor_run_item")
                    .fetch_one(&lib.pool)
            )
            .unwrap(),
        4
    );
    assert_eq!(omoide_tasks::state::get_failure_count(&id), 1);
    lib.set_status(&id, status::CANCELLED);
    omoide_tasks::pipeline::mark_crashed(
        &mut s,
        &id,
        &omoide_tasks::media_processing::TaskError::Failed("test failure".into()),
    );
    assert_eq!(lib.row(&id).status, status::CANCELLED);
}
