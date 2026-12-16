//! P3-8: person clustering, merging, leftover matching and relationships
//! against Python (`out/clustering/` from `dump_clustering_fixtures.py`).
//!
//! `clustering_matches_python`: per algorithm (HDBSCAN, Chinese Whispers)
//! replays Python's steps on a copy of `base.db` and compares the state
//! after each run: the task row, `person` (all columns), face assignments
//! and their `face_embeddings` mirror, `person_relationship`,
//! `personmedialink`, `persontaglink`, `timelineevent` exactly, and the
//! face partition's adjusted Rand index (must be ≥ 0.98).
//!
//! Two fixes change what Python stored (FACE-1): the task's counts
//! accumulate the leftover pass too (F124), so the task must complete with
//! `processed == total` and at least Python's total; and leftover matching
//! rebuilds the centroids of the persons it extends (F120), so each stored
//! centroid must equal, bit for bit, the centroid of the person's final
//! faces. The distance to Python's stale centroids is printed.
//!
//! `full_identification_not_worse` (needs `--full`): clusters the copy of
//! the Full profile with every face unassigned and scores it with the same
//! `score_identification.py` as Python: errors on named faces must not
//! exceed Python's.
//!
//! `cargo test -p parity --features omoide-ml/load-dynamic --release --test clustering -- --ignored --nocapture`

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use omoide_config::{AppSettings, RuntimeEnv, os_app_config_dir, settings_from_mapping};
use omoide_db::SqlitePool;
use omoide_db::repo::tasks;
use omoide_tasks::person_clustering::{ClusterAlgorithm, run_person_clustering_with};
use omoide_tasks::processor::Context;
use omoide_tasks::session::Session;
use parity::fixtures_dir;
use serde_json::{Value, json};
use sqlx::{Column, Row, TypeInfo, ValueRef};

const SNAPSHOT: [(&str, &str); 7] = [
    (
        "person",
        "SELECT id, name, age, gender, views, is_favorite, profile_face_id, appearance_count \
         FROM person ORDER BY id",
    ),
    ("face", "SELECT id, person_id FROM face ORDER BY id"),
    (
        "face_embeddings",
        "SELECT face_id, person_id FROM face_embeddings ORDER BY face_id",
    ),
    (
        "person_relationship",
        "SELECT person_a_id, person_b_id, coappearance_count, last_media_id, \
         updated_at IS NOT NULL AS has_updated_at FROM person_relationship \
         ORDER BY person_a_id, person_b_id",
    ),
    (
        "personmedialink",
        "SELECT person_id, media_id FROM personmedialink ORDER BY person_id, media_id",
    ),
    (
        "persontaglink",
        "SELECT person_id, tag_id FROM persontaglink ORDER BY person_id, tag_id",
    ),
    (
        "timelineevent",
        "SELECT id, title, person_id FROM timelineevent ORDER BY id",
    ),
];

/// A row as Python's SQLAlchemy returns it: ints, floats, text or null.
fn row_json(row: &sqlx::sqlite::SqliteRow) -> Value {
    let mut obj = serde_json::Map::new();
    for (i, col) in row.columns().iter().enumerate() {
        let raw = row.try_get_raw(i).unwrap();
        let v = if raw.is_null() {
            Value::Null
        } else {
            match raw.type_info().name() {
                "INTEGER" | "BOOLEAN" => json!(row.get::<i64, _>(i)),
                "REAL" => json!(row.get::<f64, _>(i)),
                _ => json!(row.get::<String, _>(i)),
            }
        };
        obj.insert(col.name().to_string(), v);
    }
    Value::Object(obj)
}

fn settings(config: &Value, data_dir: &Path, is_binary: bool) -> AppSettings {
    let map = serde_json::from_value(config.clone()).unwrap();
    let mut s =
        settings_from_mapping(map, &RuntimeEnv::isolated(os_app_config_dir()), data_dir).unwrap();
    s.general.is_binary = is_binary;
    s
}

struct Db {
    rt: tokio::runtime::Runtime,
    pool: SqlitePool,
    ctx: Context,
    /// Python's algorithm for the run: Chinese Whispers in its desktop
    /// build. The app itself always runs HDBSCAN (F356).
    algorithm: ClusterAlgorithm,
}

impl Db {
    /// Copies `source` into a fresh data dir and opens it.
    fn open(source: &Path, config: &Value, data_dir: &Path, is_binary: bool) -> Db {
        let st = settings(config, data_dir, is_binary);
        let path = st.general.database_path();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::copy(source, &path).unwrap();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let pool = rt.block_on(omoide_db::connect(&path)).unwrap();
        rt.block_on(omoide_db::prepare_database(&pool, 512))
            .unwrap();
        let ctx = Context {
            settings: Arc::new(st),
            ffmpeg: None,
        };
        let algorithm = if is_binary {
            ClusterAlgorithm::ChineseWhispers
        } else {
            ClusterAlgorithm::Hdbscan
        };
        Db {
            rt,
            pool,
            ctx,
            algorithm,
        }
    }

    fn exec(&self, sql: &str) {
        self.rt
            .block_on(sqlx::query(sqlx::AssertSqlSafe(sql.to_string())).execute(&self.pool))
            .unwrap();
    }

    fn query(&self, sql: &str) -> Vec<Value> {
        self.rt.block_on(async {
            sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
                .fetch_all(&self.pool)
                .await
                .unwrap()
                .iter()
                .map(row_json)
                .collect()
        })
    }

    /// Runs `cluster_persons`; returns the task row and the seconds taken.
    fn cluster(&self) -> (Value, f64) {
        let mut s = Session::open(self.rt.handle().clone(), self.pool.clone()).unwrap();
        let id = s
            .run(|c| Box::pin(async move { tasks::create(c, "cluster_persons").await }))
            .unwrap();
        let started = Instant::now();
        run_person_clustering_with(&mut s, &self.ctx, &id, self.algorithm).unwrap();
        let secs = started.elapsed().as_secs_f64();
        let task = self.rt.block_on(async {
            let row = sqlx::query(
                "SELECT task_type, status, total, processed FROM processingtask WHERE id = ?",
            )
            .bind(&id)
            .fetch_one(&self.pool)
            .await
            .unwrap();
            row_json(&row)
        });
        (task, secs)
    }

    /// `compute_person_centroid` over the person's current faces.
    fn centroid_of_faces(&self, person_id: i64) -> Option<Vec<f32>> {
        self.rt.block_on(async {
            let mut c = self.pool.acquire().await.unwrap();
            omoide_db::repo::persons::compute_person_centroid(&mut c, person_id)
                .await
                .unwrap()
        })
    }

    fn centroids(&self) -> Vec<(i64, Vec<f32>)> {
        self.rt.block_on(async {
            let rows: Vec<(i64, Vec<u8>)> = sqlx::query_as(
                "SELECT person_id, embedding FROM person_embeddings ORDER BY person_id",
            )
            .fetch_all(&self.pool)
            .await
            .unwrap();
            rows.into_iter()
                .map(|(p, b)| {
                    let v = b
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|c| f32::from_le_bytes(*c))
                        .collect();
                    (p, v)
                })
                .collect()
        })
    }
}

/// Adjusted Rand index of two face → person maps (unassigned faces are
/// singletons).
fn ari(a: &[(i64, Option<i64>)], b: &HashMap<i64, Option<i64>>) -> f64 {
    let label = |face: i64, p: Option<i64>| p.map_or(format!("u{face}"), |p| format!("p{p}"));
    let mut table: HashMap<(String, String), f64> = HashMap::new();
    let mut rows: HashMap<String, f64> = HashMap::new();
    let mut cols: HashMap<String, f64> = HashMap::new();
    let mut n = 0.0;
    for (face, pa) in a {
        let Some(pb) = b.get(face) else { continue };
        let (x, y) = (label(*face, *pa), label(*face, *pb));
        *table.entry((x.clone(), y.clone())).or_default() += 1.0;
        *rows.entry(x).or_default() += 1.0;
        *cols.entry(y).or_default() += 1.0;
        n += 1.0;
    }
    let c2 = |v: f64| v * (v - 1.0) / 2.0;
    let index: f64 = table.values().map(|v| c2(*v)).sum();
    let sa: f64 = rows.values().map(|v| c2(*v)).sum();
    let sb: f64 = cols.values().map(|v| c2(*v)).sum();
    let expected = sa * sb / c2(n);
    let max = (sa + sb) / 2.0;
    if (max - expected).abs() < f64::EPSILON {
        return 1.0;
    }
    (index - expected) / (max - expected)
}

fn faces(rows: &[Value]) -> Vec<(i64, Option<i64>)> {
    rows.iter()
        .map(|r| (r["id"].as_i64().unwrap(), r["person_id"].as_i64()))
        .collect()
}

/// Compares one table; returns the number of differing rows (and records
/// the first few).
fn compare(
    name: &str,
    table: &str,
    got: &[Value],
    want: &[Value],
    failures: &mut Vec<String>,
) -> usize {
    let diff =
        got.len().abs_diff(want.len()) + got.iter().zip(want).filter(|(g, w)| g != w).count();
    if diff > 0 {
        let first: Vec<String> = got
            .iter()
            .zip(want)
            .filter(|(g, w)| g != w)
            .take(3)
            .map(|(g, w)| format!("{g} vs Python {w}"))
            .collect();
        failures.push(format!(
            "{name}: {table}: {} rows (Python {}), {diff} differ; {}",
            got.len(),
            want.len(),
            first.join(" | ")
        ));
    }
    diff
}

fn without(rows: &[Value], key: &str) -> Vec<Value> {
    rows.iter()
        .map(|r| {
            let mut r = r.clone();
            r.as_object_mut().unwrap().remove(key);
            r
        })
        .collect()
}

#[test]
#[ignore = "clusters the fixture faces; run with --ignored"]
fn clustering_matches_python() {
    let Some(root) = fixtures_dir() else { return };
    let out = root.join("out/clustering");
    let Ok(meta) = std::fs::read_to_string(out.join("clustering.json")) else {
        eprintln!("SKIP: out/clustering missing (dump_clustering_fixtures.py)");
        return;
    };
    let meta: Value = serde_json::from_str(&meta).unwrap();
    let mut failures: Vec<String> = Vec::new();
    for (algorithm, run) in meta["algorithms"].as_object().unwrap() {
        // HDBSCAN's labels differ from Python's in a face or two (P2-9:
        // PCA's randomized solver); everything after the labels is checked
        // exactly on the Chinese Whispers runs.
        let exact = algorithm == "cw";
        let mut sink = Vec::new();
        let data_dir = tempfile::tempdir().unwrap();
        let mut db = Db::open(
            &out.join("base.db"),
            &meta["config"],
            data_dir.path(),
            run["is_binary"].as_bool().unwrap(),
        );
        // These snapshots describe Python's original seeding, radius and
        // matching rules. Full identification scoring uses production HDBSCAN.
        if db.algorithm == ClusterAlgorithm::Hdbscan {
            db.algorithm = ClusterAlgorithm::ReferenceHdbscan;
        }
        for step in run["steps"].as_array().unwrap() {
            let name = format!("{algorithm}/{}", step["name"].as_str().unwrap());
            let mut hard: Vec<String> = Vec::new();
            let fails = if exact { &mut failures } else { &mut sink };
            for sql in step["ops"].as_array().unwrap() {
                db.exec(sql.as_str().unwrap());
            }
            let (task, secs) = db.cluster();
            let want = &step["state"];
            let want_task = &step["task"];
            let task_ok = task["task_type"] == want_task["task_type"]
                && task["status"] == want_task["status"]
                && task["processed"] == task["total"]
                && task["total"].as_i64() >= want_task["total"].as_i64();
            if !task_ok {
                fails.push(format!("{name}: task {task} vs Python {want_task}"));
            }
            let mut differing = Vec::new();
            for (table, sql) in SNAPSHOT {
                let got = db.query(sql);
                let expected = want[table].as_array().unwrap();
                // The profile face of a person is the member most similar
                // to the centroid; on near-ties (two-face clusters) float32
                // BLAS rounding decides (F123), so it is checked separately.
                let diff = if table == "person" {
                    compare(
                        &name,
                        table,
                        &without(&got, "profile_face_id"),
                        &without(expected, "profile_face_id"),
                        fails,
                    )
                } else {
                    compare(&name, table, &got, expected, fails)
                };
                if diff > 0 {
                    differing.push(format!("{table} {diff}"));
                }
            }
            let got_faces = faces(&db.query(SNAPSHOT[1].1));
            let owner: HashMap<i64, Option<i64>> = got_faces.iter().copied().collect();
            let mut profile_diffs = 0;
            for (g, w) in db
                .query(SNAPSHOT[0].1)
                .iter()
                .zip(want["person"].as_array().unwrap())
            {
                if g["profile_face_id"] != w["profile_face_id"] {
                    profile_diffs += 1;
                }
                let face = g["profile_face_id"].as_i64();
                if face.and_then(|f| owner.get(&f).copied().flatten()) != g["id"].as_i64() {
                    hard.push(format!(
                        "{name}: profile face of {} is not one of its faces",
                        g["id"]
                    ));
                }
            }
            let want_faces: HashMap<i64, Option<i64>> = faces(want["face"].as_array().unwrap())
                .into_iter()
                .collect();
            let score = ari(&got_faces, &want_faces);
            let centroids = db.centroids();
            let want_centroids = want["person_embeddings"].as_array().unwrap();
            let mut max_diff = 0f64;
            if centroids.len() == want_centroids.len() {
                for ((p, v), w) in centroids.iter().zip(want_centroids) {
                    if Some(*p) != w["person_id"].as_i64() {
                        fails.push(format!(
                            "{name}: centroid of {p} vs Python {}",
                            w["person_id"]
                        ));
                        break;
                    }
                    for (a, b) in v.iter().zip(w["embedding"].as_array().unwrap()) {
                        max_diff = max_diff.max((f64::from(*a) - b.as_f64().unwrap()).abs());
                    }
                }
            } else {
                fails.push(format!(
                    "{name}: {} centroids, Python {}",
                    centroids.len(),
                    want_centroids.len()
                ));
            }
            for (p, stored) in &centroids {
                let fresh = db.centroid_of_faces(*p);
                if fresh.as_ref() != Some(stored) {
                    fails.push(format!(
                        "{name}: stored centroid of {p} is not its faces' centroid"
                    ));
                }
            }
            if score < 0.98 {
                hard.push(format!("{name}: ARI {score:.5} < 0.98"));
            }
            let persons = want["person"].as_array().unwrap().len();
            println!(
                "{name}: {persons} persons, ARI {score:.5}, centroid max diff to Python {max_diff:.1e}, \
                 profile faces differing {profile_diffs}, other differences: [{}], \
                 Rust {secs:.2}s (Python {:.2}s)",
                differing.join(", "),
                step["seconds"].as_f64().unwrap_or(0.0)
            );
            failures.extend(hard);
        }
        for s in &sink {
            println!(
                "  (not exact, HDBSCAN labels) {}",
                s.chars().take(300).collect::<String>()
            );
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

fn venv_python() -> PathBuf {
    if let Some(python) = std::env::var_os("OMOIDE_TEST_PYTHON") {
        return PathBuf::from(python);
    }
    let root = fixtures_dir().unwrap();
    let repo = root.ancestors().nth(3).unwrap().to_path_buf();
    repo.join(".venv/Scripts/python.exe")
}

#[test]
#[ignore = "clusters a copy of the Full profile (--full fixture); run with --ignored"]
fn full_identification_not_worse() {
    let Some(root) = fixtures_dir() else { return };
    // OMOIDE_FULL_META points at another meta file, e.g. one without
    // Python results yet ({"base", "labels", "python": {"cw": {}}}): the
    // Rust runs are then only scored.
    let meta_path = std::env::var_os("OMOIDE_FULL_META")
        .map_or_else(|| root.join("out/clustering/full.json"), PathBuf::from);
    let Ok(meta) = std::fs::read_to_string(&meta_path) else {
        eprintln!("SKIP: out/clustering/full.json missing (dump_clustering_fixtures.py --full)");
        return;
    };
    let meta: Value = serde_json::from_str(&meta).unwrap();
    let config: Value = serde_json::from_str::<Value>(
        &std::fs::read_to_string(root.join("out/clustering/clustering.json")).unwrap(),
    )
    .unwrap()["config"]
        .clone();
    let base = PathBuf::from(meta["base"].as_str().unwrap());
    let labels = meta["labels"].as_str().unwrap();
    let script = root
        .ancestors()
        .nth(3)
        .unwrap()
        .join("scripts/rust_port/score_identification.py");
    let mut failures = Vec::new();
    for (algorithm, python) in meta["python"].as_object().unwrap() {
        let work = tempfile::tempdir_in(base.parent().unwrap()).unwrap();
        let db = Db::open(&base, &config, work.path(), algorithm == "cw");
        let (task, secs) = db.cluster();
        let db_path = db.ctx.settings.general.database_path();
        db.rt.block_on(async {
            sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
                .execute(&db.pool)
                .await
                .unwrap();
        });
        let mut cmd = std::process::Command::new(venv_python());
        cmd.arg("-I").arg(&script).arg(&db_path).arg(labels);
        // Rust's assignments stay next to the base for later comparisons.
        cmd.arg("--assignments").arg(base.with_file_name(format!(
            "rust_{algorithm}{}_assignments.json",
            std::env::var("OMOIDE_FULL_TAG").unwrap_or_default()
        )));
        if let Some(reference) = python["assignments"].as_str() {
            cmd.arg("--reference").arg(reference);
        }
        let scored = cmd.output().unwrap();
        assert!(
            scored.status.success(),
            "{}",
            String::from_utf8_lossy(&scored.stderr)
        );
        let score: Value = serde_json::from_slice(&scored.stdout).unwrap();
        let want = &python["score"];
        println!(
            "full/{algorithm}: Rust {secs:.1}s (Python {:.1}s), task {task}\n  Rust   {score}\n  Python {want}",
            python["seconds"].as_f64().unwrap_or(0.0)
        );
        if want.is_object() && score["errors"].as_i64() > want["errors"].as_i64() {
            failures.push(format!(
                "full/{algorithm}: {} errors, Python {}",
                score["errors"], want["errors"]
            ));
        }
        drop(db);
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
