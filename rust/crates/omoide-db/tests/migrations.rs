//! P1-5: the ported Alembic chain.
//!
//! 1. A fresh database migrated by Rust has byte-identical `sqlite_master`
//!    text to one migrated by Python (`docs/rust-port/schema/alembic_head_full.sql`).
//! 2. Upgrading from every intermediate revision reaches the same schema, and
//!    the data steps behave like Python's.
//! 3. (local fixtures) A copy of the real, drifted dev DB upgraded by Rust equals
//!    the copy upgraded by Python; Rust reads Python's DB with identical KNN results.

use omoide_db::{
    ALEMBIC_HEAD, MigrationError, REVISIONS, connect, prepare_database, run_migrations,
    run_migrations_to,
};
use sqlx::{Row, SqlitePool};
use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

fn fixtures_dir() -> PathBuf {
    std::env::var_os("OMOIDE_PARITY_FIXTURES")
        .map(PathBuf::from)
        .unwrap_or_else(|| repo_root().join("docs/rust-port/fixtures"))
}

/// `dump_baseline_schema.py::_read_schema` + `_write_sql`, without the header.
async fn schema_dump(pool: &SqlitePool) -> String {
    let mut rows: Vec<(String, String, String, String)> =
        sqlx::query_as("SELECT type, name, tbl_name, sql FROM sqlite_master WHERE sql IS NOT NULL")
            .fetch_all(pool)
            .await
            .unwrap();
    let order = |t: &str| match t {
        "table" => 0,
        "index" => 1,
        "view" => 2,
        "trigger" => 3,
        _ => 9,
    };
    rows.sort_by(|a, b| (order(&a.0), &a.2, &a.1).cmp(&(order(&b.0), &b.2, &b.1)));
    let mut out = String::new();
    for (ty, name, _, sql) in rows {
        out.push_str(&format!("-- {ty}: {name}\n{};\n\n", sql.trim()));
    }
    out.trim_end().to_owned()
}

fn reference_body(path: &Path) -> String {
    let text = std::fs::read_to_string(path).unwrap().replace("\r\n", "\n");
    // Header comment lines, then one blank line, then the entries.
    let body = text.split_once("\n\n").unwrap().1;
    body.trim_end().to_owned()
}

#[test]
fn reference_schema_accepts_lf_and_crlf_checkouts() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("schema.sql");
    let schema =
        "-- generated reference\n\n-- table: example\nCREATE TABLE example (id INTEGER);\n";
    for text in [schema.to_owned(), schema.replace('\n', "\r\n")] {
        std::fs::write(&path, text).unwrap();
        assert_eq!(
            reference_body(&path),
            "-- table: example\nCREATE TABLE example (id INTEGER);"
        );
    }
}

fn first_difference(a: &str, b: &str) -> String {
    for (i, (x, y)) in a.lines().zip(b.lines()).enumerate() {
        if x != y {
            return format!("line {}: rust {x:?} != python {y:?}", i + 1);
        }
    }
    format!(
        "lengths differ: {} vs {} lines",
        a.lines().count(),
        b.lines().count()
    )
}

async fn fresh_pool(dir: &Path) -> SqlitePool {
    connect(&dir.join("omoide.db")).await.unwrap()
}

#[tokio::test]
async fn fresh_database_matches_python_schema_byte_for_byte() {
    let dir = tempfile::tempdir().unwrap();
    let pool = fresh_pool(dir.path()).await;
    let report = run_migrations(&pool, 512).await.unwrap();
    assert_eq!(report.from, None);
    assert_eq!(report.to.as_deref(), Some(ALEMBIC_HEAD));
    assert_eq!(report.applied.len(), REVISIONS.len());
    prepare_database(&pool, 512).await.unwrap(); // no-op + scene_embeddings

    let rust = schema_dump(&pool).await;
    let python = reference_body(&repo_root().join("docs/rust-port/schema/alembic_head_full.sql"));
    assert!(rust == python, "{}", first_difference(&rust, &python));

    // Idempotent: nothing left to do.
    let again = run_migrations(&pool, 512).await.unwrap();
    assert!(again.applied.is_empty());
}

async fn seed(pool: &SqlitePool) {
    // Rows every revision can hold (initial-migration columns only).
    for sql in [
        "INSERT INTO media (id, path, filename, size, views, inserted_at, created_at, faces_extracted, embeddings_created, ran_auto_tagging, extracted_scenes, is_favorite) VALUES (1, '/m/a.jpg', 'a.jpg', 10, 0, '2026-01-01 00:00:00.000000', '2026-01-01 00:00:00.000000', 0, 0, 0, 0, 0)",
        "INSERT INTO media (id, path, filename, size, views, inserted_at, created_at, faces_extracted, embeddings_created, ran_auto_tagging, extracted_scenes, is_favorite) VALUES (2, '/m/b.jpg', 'b.jpg', 20, 0, '2026-01-01 00:00:00.000000', '2026-01-01 00:00:00.000000', 0, 0, 0, 0, 0)",
        "INSERT INTO tag (id, name) VALUES (1, 'dog'), (2, 'cat')",
        "INSERT INTO mediataglink (media_id, tag_id, auto_score) VALUES (1, 1, NULL), (1, 2, 0.4), (2, 2, NULL)",
        "INSERT INTO processingtask (id, task_type, status, total, processed, created_at) VALUES ('t1', 'scan', 'completed', 1, 1, '2026-01-01 00:00:00.000000'), ('t2', 'scan', 'broken', 1, 0, '2026-01-01 00:00:00.000000')",
        "INSERT INTO exifdata (id, media_id, lat, lon) VALUES (1, 1, 50.0, 8.0)",
    ] {
        sqlx::query(sql).execute(pool).await.unwrap();
    }
}

#[tokio::test]
async fn upgrades_from_every_revision_reach_the_same_schema() {
    let python = reference_body(&repo_root().join("docs/rust-port/schema/alembic_head_full.sql"));
    for (stop, &(start_rev, _)) in REVISIONS.iter().enumerate() {
        let dir = tempfile::tempdir().unwrap();
        let pool = fresh_pool(dir.path()).await;
        run_migrations_to(&pool, start_rev, 512).await.unwrap();
        seed(&pool).await;

        let report = run_migrations(&pool, 512).await.unwrap();
        assert_eq!(report.from.as_deref(), Some(start_rev));
        assert_eq!(report.applied.len(), REVISIONS.len() - 1 - stop);
        omoide_db::ensure_vec_tables(&pool, 512).await.unwrap();

        let rust = schema_dump(&pool).await;
        assert!(
            rust == python,
            "from {}: {}",
            start_rev,
            first_difference(&rust, &python)
        );

        // remove_broken_status (71b51c6758b2) ran iff we started before it.
        let tasks: Vec<String> = sqlx::query_scalar("SELECT id FROM processingtask ORDER BY id")
            .fetch_all(&pool)
            .await
            .unwrap();
        let broken_removed = stop < 5;
        assert_eq!(
            tasks.len(),
            if broken_removed { 1 } else { 2 },
            "from {stop}"
        );

        // add_tagging_feedback backfills manual tags (auto_score NULL), only
        // when it runs, i.e. always except when starting at head.
        let feedback: Vec<(i64, i64, bool)> = sqlx::query_as(
            "SELECT media_id, tag_id, accepted FROM mediatagfeedback ORDER BY media_id, tag_id",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        if stop < REVISIONS.len() - 1 {
            assert_eq!(feedback, [(1, 1, true), (2, 2, true)], "from {stop}");
        } else {
            assert!(feedback.is_empty());
        }
    }
}

#[tokio::test]
async fn unknown_revision_is_reported_and_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let pool = fresh_pool(dir.path()).await;
    run_migrations(&pool, 512).await.unwrap();
    sqlx::query("UPDATE alembic_version SET version_num = 'ffffffffffff'")
        .execute(&pool)
        .await
        .unwrap();
    let before = schema_dump(&pool).await;
    assert!(!before.contains("scene_embeddings"));
    assert!(
        matches!(prepare_database(&pool, 512).await, Err(MigrationError::UnknownRevision(revision)) if revision == "ffffffffffff")
    );
    assert_eq!(schema_dump(&pool).await, before);
    let version: String = sqlx::query_scalar("SELECT version_num FROM alembic_version")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(version, "ffffffffffff");

    sqlx::query("INSERT INTO alembic_version VALUES (?)")
        .bind(ALEMBIC_HEAD)
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        prepare_database(&pool, 512).await,
        Err(MigrationError::MultipleRevisions(_))
    ));
    assert_eq!(schema_dump(&pool).await, before);
}

const BEFORE_TAGGING: &str = "e8f9a0b1c2d3";
const PARTIAL_FEEDBACK: &str = "CREATE TABLE mediatagfeedback (
    media_id INTEGER NOT NULL, tag_id INTEGER NOT NULL, accepted BOOLEAN NOT NULL,
    updated_at DATETIME NOT NULL, PRIMARY KEY (media_id, tag_id),
    FOREIGN KEY(media_id) REFERENCES media (id), FOREIGN KEY(tag_id) REFERENCES tag (id)
)";

#[tokio::test]
async fn partial_tagging_upgrade_preserves_feedback_and_backfills_only_missing_manual_tags() {
    let dir = tempfile::tempdir().unwrap();
    let pool = fresh_pool(dir.path()).await;
    run_migrations_to(&pool, BEFORE_TAGGING, 512).await.unwrap();
    seed(&pool).await;
    for sql in [
        "ALTER TABLE mediataglink ADD COLUMN auto_source VARCHAR",
        "UPDATE mediataglink SET auto_source = 'clip' WHERE auto_score IS NOT NULL",
        PARTIAL_FEEDBACK,
        "INSERT INTO mediatagfeedback VALUES (1, 1, 0, '2026-01-02 00:00:00')",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }

    prepare_database(&pool, 512).await.unwrap();
    let feedback = || {
        sqlx::query_as::<_, (i64, i64, bool, String)>(
        "SELECT media_id, tag_id, accepted, updated_at FROM mediatagfeedback ORDER BY media_id, tag_id",
    ).fetch_all(&pool)
    };
    let rows = feedback().await.unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0], (1, 1, false, "2026-01-02 00:00:00".to_owned()));
    assert!(matches!(rows[1], (2, 2, true, _)));
    let auto_source: String =
        sqlx::query_scalar("SELECT auto_source FROM mediataglink WHERE auto_score IS NOT NULL")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(auto_source, "clip");

    sqlx::query("INSERT INTO taggingfeature (media_id, recipe, source_mtime_ns, source_size, dimension, vectors) VALUES (1, 'stored', 100, 10, 1, x'0000803F')")
        .execute(&pool).await.unwrap();
    assert!(run_migrations(&pool, 512).await.unwrap().applied.is_empty());

    // Simulate all schema steps and the backfill completing before the stamp did.
    let schema = schema_dump(&pool).await;
    sqlx::query("UPDATE alembic_version SET version_num = ?")
        .bind(BEFORE_TAGGING)
        .execute(&pool)
        .await
        .unwrap();
    let report = run_migrations(&pool, 512).await.unwrap();
    assert_eq!(report.applied, [ALEMBIC_HEAD]);
    assert_eq!(feedback().await.unwrap(), rows);
    assert_eq!(schema_dump(&pool).await, schema);
    let feature: (String, Vec<u8>) =
        sqlx::query_as("SELECT recipe, vectors FROM taggingfeature WHERE media_id = 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(feature, ("stored".to_owned(), 1_f32.to_le_bytes().to_vec()));
}

#[tokio::test]
async fn incompatible_tagging_index_rolls_back_and_skips_vector_setup() {
    let dir = tempfile::tempdir().unwrap();
    let pool = fresh_pool(dir.path()).await;
    run_migrations_to(&pool, BEFORE_TAGGING, 512).await.unwrap();
    for sql in [
        PARTIAL_FEEDBACK,
        "CREATE INDEX ix_mediatagfeedback_tag_id ON mediatagfeedback (media_id)",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }
    let before = schema_dump(&pool).await;
    let error = prepare_database(&pool, 512).await.unwrap_err();
    assert!(matches!(
        error,
        MigrationError::Failed {
            revision: ALEMBIC_HEAD,
            ..
        }
    ));
    assert!(error.to_string().contains("ix_mediatagfeedback_tag_id"));
    assert_eq!(schema_dump(&pool).await, before);
    let version: String = sqlx::query_scalar("SELECT version_num FROM alembic_version")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(version, BEFORE_TAGGING);
}

// ---------------------------------------------------------------------------
// Local fixtures (dump_migration_fixtures.py): real dev DB, gitignored.

fn copy_db(src: &Path, dir: &Path) -> PathBuf {
    let dst = dir.join("omoide.db");
    std::fs::copy(src, &dst).unwrap();
    dst
}

/// All rows of all regular tables, as text, for data comparison. Columns whose
/// values are generated at migration time are skipped.
async fn table_contents(pool: &SqlitePool) -> Vec<(String, Vec<String>)> {
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND sql NOT LIKE 'CREATE VIRTUAL%' AND name NOT LIKE 'sqlite_%' ORDER BY name",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    let mut out = Vec::new();
    for t in tables {
        let skip = if t == "mediatagfeedback" {
            ", updated_at"
        } else {
            ""
        };
        let sql = format!("SELECT * FROM \"{t}\" ORDER BY rowid");
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql)).fetch_all(pool).await;
        let rows = match rows {
            Ok(rows) => rows,
            // WITHOUT ROWID-free tables all have rowid; vec0 shadow tables too.
            Err(e) => panic!("{t}: {e}"),
        };
        let mut lines = Vec::new();
        for row in rows {
            let mut cells = Vec::new();
            for (i, col) in row.columns().iter().enumerate() {
                use sqlx::Column;
                if !skip.is_empty() && col.name() == "updated_at" {
                    continue;
                }
                let v: Option<Vec<u8>> = row
                    .try_get::<Option<Vec<u8>>, _>(i)
                    .ok()
                    .flatten()
                    .or_else(|| {
                        row.try_get::<Option<String>, _>(i)
                            .ok()
                            .flatten()
                            .map(String::into_bytes)
                    })
                    .or_else(|| {
                        row.try_get::<Option<i64>, _>(i)
                            .ok()
                            .flatten()
                            .map(|x| x.to_string().into_bytes())
                    })
                    .or_else(|| {
                        row.try_get::<Option<f64>, _>(i)
                            .ok()
                            .flatten()
                            .map(|x| x.to_string().into_bytes())
                    });
                cells.push(format!("{v:?}"));
            }
            lines.push(cells.join("|"));
        }
        out.push((t, lines));
    }
    out
}

#[tokio::test]
async fn real_dev_db_upgrade_matches_python() {
    let fx = fixtures_dir().join("db");
    let (before, python_head) = (fx.join("dev_before.db"), fx.join("dev_python_head.db"));
    if !before.exists() || !python_head.exists() {
        eprintln!("skipped: run scripts/rust_port/dump_migration_fixtures.py");
        return;
    }
    let dir_r = tempfile::tempdir().unwrap();
    let dir_p = tempfile::tempdir().unwrap();
    let rust_pool = connect(&copy_db(&before, dir_r.path())).await.unwrap();
    let py_pool = connect(&copy_db(&python_head, dir_p.path())).await.unwrap();

    let report = run_migrations(&rust_pool, 512).await.unwrap();
    assert_eq!(report.to.as_deref(), Some(ALEMBIC_HEAD));
    omoide_db::ensure_vec_tables(&rust_pool, 512).await.unwrap();

    let (rs, ps) = (schema_dump(&rust_pool).await, schema_dump(&py_pool).await);
    assert!(rs == ps, "schema: {}", first_difference(&rs, &ps));

    let (rc, pc) = (
        table_contents(&rust_pool).await,
        table_contents(&py_pool).await,
    );
    assert_eq!(rc.len(), pc.len());
    for ((rt, rrows), (pt, prows)) in rc.iter().zip(&pc) {
        assert_eq!(rt, pt);
        assert!(
            rrows == prows,
            "table {rt}: {} vs {} rows, contents differ",
            rrows.len(),
            prows.len()
        );
    }
}

#[tokio::test]
async fn reads_python_db_with_identical_knn() {
    let fx = fixtures_dir().join("db");
    let (db, reference) = (fx.join("dev_python_head.db"), fx.join("dev_reference.json"));
    if !db.exists() || !reference.exists() {
        eprintln!("skipped: run scripts/rust_port/dump_migration_fixtures.py");
        return;
    }
    let reference: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(reference).unwrap()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let pool = connect(&copy_db(&db, dir.path())).await.unwrap();

    // Already at head: nothing to migrate.
    assert!(run_migrations(&pool, 512).await.unwrap().applied.is_empty());

    for (table, count) in reference["row_counts"].as_object().unwrap() {
        let sql = format!("SELECT COUNT(*) FROM \"{table}\"");
        let n: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(n, count.as_i64().unwrap(), "{table}");
    }

    for m in reference["media_sample"].as_array().unwrap() {
        let row = sqlx::query("SELECT path, size FROM media WHERE id = ?")
            .bind(m["id"].as_i64().unwrap())
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(row.get::<String, _>("path"), m["path"].as_str().unwrap());
        assert_eq!(row.get::<i64, _>("size"), m["size"].as_i64().unwrap());
    }

    let id_cols = [
        ("media_embeddings", "media_id"),
        ("face_embeddings", "face_id"),
        ("scene_embeddings", "scene_id"),
        ("person_embeddings", "rowid"),
    ];
    let k = reference["knn_k"].as_i64().unwrap();
    let mut queries = 0;
    for (table, id_col) in id_cols {
        for case in reference["knn"][table].as_array().unwrap() {
            let sql = format!("SELECT embedding FROM {table} WHERE {id_col} = ?");
            let query: Vec<u8> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
                .bind(case["query_id"].as_i64().unwrap())
                .fetch_one(&pool)
                .await
                .unwrap();
            let sql = format!(
                "SELECT {id_col} AS id, distance FROM {table} WHERE embedding MATCH ? AND k = ? ORDER BY distance"
            );
            let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(query)
                .bind(k)
                .fetch_all(&pool)
                .await
                .unwrap();
            let expected = case["results"].as_array().unwrap();
            assert_eq!(rows.len(), expected.len(), "{table}");
            for (row, exp) in rows.iter().zip(expected) {
                assert_eq!(
                    row.get::<i64, _>("id"),
                    exp["id"].as_i64().unwrap(),
                    "{table}"
                );
                let d: f64 = row.get("distance");
                assert!(
                    (d - exp["distance"].as_f64().unwrap()).abs() < 1e-6,
                    "{table}"
                );
            }
            queries += 1;
        }
    }
    assert!(queries > 0);
}
