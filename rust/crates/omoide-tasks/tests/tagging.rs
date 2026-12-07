//! `apply_tag_predictions` on a hand-built database: manual tags and
//! rejections survive, unmatched auto tags go, new tags are created, and the
//! sidecar is written only when something changed and writes are enabled.
//! (The parity crate's `processing` test covers the predictions themselves.)
//!
//! `cargo test -p omoide-tasks --features load-dynamic --test tagging`

use std::collections::BTreeMap;
use std::sync::Arc;

use indexmap::IndexMap;
use omoide_config::{AppSettings, MediaDirectory};
use omoide_db::SqlitePool;
use omoide_ml::tagging::TagPrediction;
use omoide_tasks::processor::Context;
use omoide_tasks::processors::apply_tag_predictions;
use omoide_tasks::session::Session;
use sqlx::Row;

struct Db {
    dir: tempfile::TempDir,
    rt: tokio::runtime::Runtime,
    pool: SqlitePool,
}

fn setup() -> Db {
    let dir = tempfile::tempdir().unwrap();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let pool = rt
        .block_on(omoide_db::connect(&dir.path().join("omoide.db")))
        .unwrap();
    rt.block_on(omoide_db::prepare_database(&pool, 512))
        .unwrap();
    let media = dir.path().join("media");
    std::fs::create_dir_all(&media).unwrap();
    let photo = media.join("a.jpg");
    std::fs::write(&photo, b"jpeg").unwrap();
    rt.block_on(async {
        sqlx::query(
            "INSERT INTO media (id, path, filename, size, views, inserted_at, created_at, faces_extracted, \
             embeddings_created, ran_auto_tagging, extracted_scenes, is_favorite, missing_confirmed, rating) \
             VALUES (1, ?, 'a.jpg', 4, 0, '2026-01-01 00:00:00.000000', '2026-01-01 00:00:00.000000', 0, 1, 0, 1, 0, 0, 3)",
        )
        .bind(photo.to_string_lossy().into_owned())
        .execute(&pool)
        .await
        .unwrap();
        for (id, name) in [(1, "dog"), (2, "cat"), (3, "beach / coast"), (4, "sunset")] {
            sqlx::query("INSERT INTO tag (id, name) VALUES (?, ?)")
                .bind(id)
                .bind(name)
                .execute(&pool)
                .await
                .unwrap();
        }
        // dog: manual; cat: auto; sunset: auto, unchanged below
        for (tag, score, source) in [
            (1, None, None),
            (2, Some(0.3), Some("s")),
            (4, Some(0.5), Some("s")),
        ] {
            sqlx::query("INSERT INTO mediataglink (media_id, tag_id, auto_score, auto_source) VALUES (1, ?, ?, ?)")
                .bind(tag)
                .bind(score)
                .bind(source)
                .execute(&pool)
                .await
                .unwrap();
        }
        sqlx::query(
            "INSERT INTO mediatagfeedback (media_id, tag_id, accepted, updated_at) \
             VALUES (1, 3, 0, '2026-01-01 00:00:00.000000')",
        )
        .execute(&pool)
        .await
        .unwrap();
    });
    Db { dir, rt, pool }
}

fn ctx(db: &Db, write_sidecars: bool) -> Context {
    let mut settings = AppSettings::default();
    settings.general.data_dir = db.dir.path().to_path_buf();
    settings.general.write_xmp_sidecars = write_sidecars;
    settings.general.media_dirs = vec![MediaDirectory {
        path: db.dir.path().join("media"),
        read_only: false,
    }];
    Context {
        settings: Arc::new(settings),
        ffmpeg: None,
    }
}

fn prediction(score: f64) -> TagPrediction {
    TagPrediction {
        score,
        threshold: 0.2,
        source: "s".into(),
    }
}

fn links(db: &Db) -> BTreeMap<String, Option<f64>> {
    db.rt.block_on(async {
        sqlx::query(
            "SELECT tag.name, l.auto_score FROM mediataglink l JOIN tag ON tag.id = l.tag_id WHERE l.media_id = 1",
        )
        .fetch_all(&db.pool)
        .await
        .unwrap()
        .iter()
        .map(|r| (r.get(0), r.get(1)))
        .collect()
    })
}

fn apply(db: &Db, ctx: &Context, predictions: &IndexMap<String, TagPrediction>) -> bool {
    let mut s = Session::open(db.rt.handle().clone(), db.pool.clone()).unwrap();
    let changed = std::thread::scope(|scope| {
        scope
            .spawn(|| apply_tag_predictions(ctx, &mut s, 1, predictions).unwrap())
            .join()
            .unwrap()
    });
    let _guard = db.rt.enter();
    drop(s);
    changed
}

#[test]
fn reconciles_auto_tags_and_writes_the_sidecar() {
    let db = setup();
    let ctx = ctx(&db, true);
    let predictions: IndexMap<String, TagPrediction> = [
        ("Dog", prediction(0.1)),           // manual: kept although unmatched
        ("cat", prediction(0.1)),           // unmatched auto tag: removed
        ("beach / coast", prediction(0.9)), // rejected: not added
        ("sunset", prediction(0.5)),        // unchanged
        ("Park", prediction(0.25)),         // new tag, stored lowercase
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v))
    .collect();
    assert!(apply(&db, &ctx, &predictions));
    assert_eq!(
        links(&db),
        BTreeMap::from([
            ("dog".to_owned(), None),
            ("park".to_owned(), Some(0.25)),
            ("sunset".to_owned(), Some(0.5)),
        ])
    );
    let sidecar = db.dir.path().join("media").join("a.jpg.xmp");
    let xml = std::fs::read_to_string(&sidecar).unwrap();
    for keyword in [
        "<rdf:li>dog</rdf:li>",
        "<rdf:li>park</rdf:li>",
        "<rdf:li>sunset</rdf:li>",
    ] {
        assert!(xml.contains(keyword), "{keyword} missing in {xml}");
    }
    assert!(xml.contains("<xmp:Rating>3</xmp:Rating>"), "{xml}");
    let state: String = db.rt.block_on(async {
        sqlx::query_scalar("SELECT xmp_state FROM media WHERE id = 1")
            .fetch_one(&db.pool)
            .await
            .unwrap()
    });
    assert!(state.starts_with("{\"stamp\": \""), "{state}");
    assert!(state.contains("\"path\": "), "{state}");

    // The same predictions again change nothing.
    std::fs::remove_file(&sidecar).unwrap();
    assert!(!apply(&db, &ctx, &predictions));
    assert!(!sidecar.exists());
}

#[test]
fn sidecar_writes_are_opt_in() {
    let db = setup();
    let ctx = ctx(&db, false);
    let predictions: IndexMap<String, TagPrediction> =
        [("cat".to_owned(), prediction(0.1))].into_iter().collect();
    assert!(apply(&db, &ctx, &predictions));
    assert!(!db.dir.path().join("media").join("a.jpg.xmp").exists());
}
