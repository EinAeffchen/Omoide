//! `cluster_persons` on synthetic embeddings (no models): two persons are
//! clustered from quality faces, a low-quality face is attached by the
//! leftover pass (with its media counted, F121), the co-appearances become
//! a relationship, and a cancel while waiting for the lock ends the task.
//! Python parity on real faces is the parity crate's `clustering` test.
//!
//! Needs onnxruntime only to link: `cargo test -p omoide-tasks --features load-dynamic`.

use std::sync::Arc;

use chrono::NaiveDate;
use omoide_config::AppSettings;
use omoide_db::SqlitePool;
use omoide_db::repo::embeddings::put_face_embedding;
use omoide_db::repo::faces::{self, NewFace};
use omoide_db::repo::scan::{NewMedia, insert_media};
use omoide_db::repo::tasks::{self, status};
use omoide_tasks::concurrency::heavy_writer;
use omoide_tasks::person_clustering::cluster_persons;
use omoide_tasks::processor::Context;
use omoide_tasks::session::Session;

const DIM: usize = 512;

struct Lib {
    _dir: tempfile::TempDir,
    rt: tokio::runtime::Runtime,
    pool: SqlitePool,
    ctx: Context,
}

/// A unit vector near axis `axis`, nudged by `jitter` on axis `axis + 1 + k`.
fn embedding(axis: usize, k: usize, jitter: f32) -> Vec<f32> {
    let mut v = vec![0f32; DIM];
    v[axis] = 1.0;
    v[axis + 1 + k] = jitter;
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    v.iter().map(|x| x / norm).collect()
}

fn library() -> Lib {
    let dir = tempfile::tempdir().unwrap();
    let mut settings = AppSettings::default();
    settings.general.data_dir = dir.path().to_path_buf();
    std::fs::create_dir_all(settings.general.database_path().parent().unwrap()).unwrap();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let pool = rt
        .block_on(omoide_db::connect(&settings.general.database_path()))
        .unwrap();
    rt.block_on(omoide_db::prepare_database(&pool, DIM))
        .unwrap();
    // media 1..=4 show person A (axis 0) and person B (axis 100); media 5
    // has one more, low-quality face of A.
    rt.block_on(async {
        let mut c = pool.acquire().await.unwrap();
        let created_at = NaiveDate::from_ymd_opt(2024, 1, 1)
            .unwrap()
            .and_hms_opt(0, 0, 0)
            .unwrap();
        for m in 1..=5usize {
            let media = insert_media(
                &mut c,
                &NewMedia {
                    path: format!("/lib/{m}.jpg"),
                    filename: format!("{m}.jpg"),
                    size: 1,
                    duration: None,
                    width: Some(10),
                    height: Some(10),
                    created_at,
                    phash: None,
                },
            )
            .await
            .unwrap()
            .unwrap();
            let people: &[(usize, f64)] = if m <= 4 {
                &[(0, 0.9), (100, 0.9)]
            } else {
                &[(0, 0.3)]
            };
            for &(axis, det) in people {
                let face = faces::insert(
                    &mut c,
                    media,
                    &NewFace {
                        thumbnail_path: String::new(),
                        bbox: [0, 0, 5, 5],
                        timestamp: None,
                        det_score: Some(det),
                        frontality: Some(0.9),
                    },
                )
                .await
                .unwrap();
                put_face_embedding(&mut c, face, &embedding(axis, m, 0.05 * m as f32))
                    .await
                    .unwrap();
            }
        }
    });
    Lib {
        _dir: dir,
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
            tasks::create(&mut c, "cluster_persons").await.unwrap()
        })
    }

    fn row(&self, id: &str) -> tasks::TaskRow {
        self.rt.block_on(async {
            let mut c = self.pool.acquire().await.unwrap();
            tasks::get(&mut c, id).await.unwrap().unwrap()
        })
    }

    fn query<T>(&self, sql: &'static str) -> Vec<T>
    where
        T: Send + Unpin + for<'r> sqlx::FromRow<'r, sqlx::sqlite::SqliteRow>,
    {
        self.rt
            .block_on(sqlx::query_as(sql).fetch_all(&self.pool))
            .unwrap()
    }

    fn run(&self, task: &str) {
        let mut s = Session::open(self.rt.handle().clone(), self.pool.clone()).unwrap();
        std::thread::scope(|scope| {
            scope
                .spawn(|| cluster_persons(&mut s, &self.ctx, task))
                .join()
                .unwrap()
        });
    }
}

#[test]
fn clusters_matches_and_links_persons() {
    let lib = library();
    let task = lib.task();
    lib.run(&task);
    let t = lib.row(&task);
    // Eight seed rows and one leftover row share cumulative progress.
    assert_eq!(
        (t.status.as_str(), t.total, t.processed),
        (status::COMPLETED, 9, 9)
    );

    // (person, appearance_count, profile face's person)
    let persons: Vec<(i64, i64, Option<i64>)> = lib.query(
        "SELECT p.id, p.appearance_count, f.person_id FROM person p \
         LEFT JOIN face f ON f.id = p.profile_face_id ORDER BY p.id",
    );
    assert_eq!(persons.len(), 2);
    for (id, _, owner) in &persons {
        assert_eq!(Some(*id), *owner, "profile face belongs to the person");
    }
    // person A got the low-quality face of media 5: 5 media (F121)
    let counts: Vec<i64> = persons.iter().map(|p| p.1).collect();
    assert_eq!(counts, vec![5, 4]);
    let unassigned: Vec<(i64,)> = lib.query("SELECT id FROM face WHERE person_id IS NULL");
    assert!(unassigned.is_empty());
    let mirror: Vec<(i64,)> = lib.query(
        "SELECT f.id FROM face f JOIN face_embeddings fe ON fe.face_id = f.id \
         WHERE fe.person_id != f.person_id",
    );
    assert!(mirror.is_empty(), "face_embeddings mirrors face.person_id");
    let centroids: Vec<(i64, Vec<u8>)> =
        lib.query("SELECT person_id, embedding FROM person_embeddings ORDER BY person_id");
    assert_eq!(
        centroids.iter().map(|c| c.0).collect::<Vec<_>>(),
        [persons[0].0, persons[1].0]
    );
    let component = f32::from_le_bytes(centroids[0].1[6 * 4..7 * 4].try_into().unwrap());
    assert!(
        component > 0.04,
        "the leftover face contributes to the rebuilt centroid"
    );
    let rels: Vec<(i64, i64, i64, Option<i64>)> = lib.query(
        "SELECT person_a_id, person_b_id, coappearance_count, last_media_id FROM person_relationship",
    );
    assert_eq!(rels, vec![(persons[0].0, persons[1].0, 4, Some(4))]);

    // a second run finds nothing to do and keeps the persons
    let again = lib.task();
    lib.run(&again);
    assert_eq!(lib.row(&again).status, status::COMPLETED);
    let after: Vec<(i64, i64, Option<i64>)> = lib.query(
        "SELECT p.id, p.appearance_count, f.person_id FROM person p \
         LEFT JOIN face f ON f.id = p.profile_face_id ORDER BY p.id",
    );
    assert_eq!(after, persons);
}

#[test]
fn invalid_seed_page_does_not_hide_later_faces() {
    let mut lib = library();
    let face_settings = &mut Arc::make_mut(&mut lib.ctx.settings).face_recognition;
    face_settings.cluster_batch_size = 4;
    face_settings.person_min_face_count = 2;
    // HDBSCAN needs small clusters allowed to split a page of four faces.
    face_settings.hdbscan_min_cluster_size = 2;
    face_settings.hdbscan_min_samples = 1;
    lib.rt.block_on(async {
        let mut connection = lib.pool.acquire().await.unwrap();
        for face_id in 1..=4 {
            put_face_embedding(&mut connection, face_id, &[0.0; DIM])
                .await
                .unwrap();
        }
    });
    let task = lib.task();
    lib.run(&task);
    let counts: Vec<(i64,)> =
        lib.query("SELECT appearance_count FROM person ORDER BY appearance_count");
    assert_eq!(counts, [(2,), (3,)]);
    let row = lib.row(&task);
    assert_eq!((row.total, row.processed), (13, 13));
}

#[test]
fn cancelled_while_waiting_for_the_lock() {
    let lib = library();
    let task = lib.task();
    let guard = heavy_writer("test", || false).unwrap();
    std::thread::scope(|scope| {
        let worker = scope.spawn(|| lib.run(&task));
        // the task has counted its seed faces once it waits for the lock
        while lib.row(&task).total != 8 {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        lib.rt
            .block_on(
                sqlx::query("UPDATE processingtask SET status = 'cancelled' WHERE id = ?")
                    .bind(&task)
                    .execute(&lib.pool),
            )
            .unwrap();
        worker.join().unwrap();
    });
    drop(guard);
    assert_eq!(lib.row(&task).status, status::CANCELLED);
    let persons: Vec<(i64,)> = lib.query("SELECT id FROM person");
    assert!(persons.is_empty());
}
