//! P3-7: scan, missing-files cleanup and XMP import end to end against
//! Python (`out/scan/` from `dump_scan_fixtures.py`).
//!
//! Replays Python's steps on the same library (renames, mtimes and sidecar
//! writes keep the files' creation times) with a fresh Rust database, and
//! after each step compares with Python's state exactly:
//! - the task rows (type, status, total, processed) and their failures
//! - `media` (every column but `inserted_at`; the missing time as a flag;
//!   photos with EXIF orientation 5–8 have their size transposed, F358),
//!   so ids, paths, sizes, dimensions, `created_at`, pHashes, thumbnail
//!   paths, errors, the XMP fields and `derived_from_id`
//! - `exifdata` (XMP locations), `tag`, `mediataglink`
//! - every thumbnail's SHA-256 by relative path
//!
//! The library is put back into its initial state before and after.
//!
//! `cargo test -p parity --features omoide-ml/load-dynamic --release --test scan -- --ignored --nocapture`

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, UNIX_EPOCH};

use omoide_config::{AppSettings, RuntimeEnv, os_app_config_dir, settings_from_mapping};
use omoide_db::SqlitePool;
use omoide_db::repo::tasks;
use omoide_media::ffmpeg::ensure_ffmpeg_available;
use omoide_tasks::maintenance::clean_missing_files;
use omoide_tasks::processor::Context;
use omoide_tasks::scan::run_scan;
use omoide_tasks::session::Session;
use omoide_tasks::state::get_task_failures;
use parity::fixtures_dir;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Column, Row, TypeInfo, ValueRef};

const MEDIA_SQL: &str = "SELECT id, path, filename, thumbnail_path, size, duration, width, height, \
     views, created_at, faces_extracted, embeddings_created, ran_auto_tagging, extracted_scenes, \
     is_favorite, phash, missing_since IS NOT NULL AS missing, missing_confirmed, laplacian_score, \
     processing_error, rating, label, title, description, xmp_state, derived_from_id FROM media \
     ORDER BY id";
const EXIF_SQL: &str = "SELECT media_id, lat, lon, city, country, location_set_manually, extracted \
     FROM exifdata ORDER BY id";
const TAG_SQL: &str = "SELECT id, name FROM tag ORDER BY id";
const LINK_SQL: &str = "SELECT media_id, tag_id, auto_score, auto_source FROM mediataglink \
     ORDER BY media_id, tag_id";

fn time_ns(ns: u64) -> std::time::SystemTime {
    UNIX_EPOCH + Duration::from_nanos(ns)
}

fn set_mtime(path: &Path, ns: u64) {
    let t = time_ns(ns);
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_times(std::fs::FileTimes::new().set_accessed(t).set_modified(t))
        .unwrap();
}

/// Applies a file operation of `scan.json` (SQL ones need the pool).
fn apply_op(out: &Path, op: &Value, sql: &mut dyn FnMut(&str)) {
    let s = |k: &str| op[k].as_str().unwrap();
    match s("op") {
        kind @ ("move" | "move_if") => {
            let (from, to) = (out.join(s("from")), out.join(s("to")));
            if kind == "move_if" && !from.exists() {
                return;
            }
            std::fs::create_dir_all(to.parent().unwrap()).unwrap();
            std::fs::rename(&from, &to).unwrap();
        }
        "utime" => set_mtime(&out.join(s("path")), op["mtime_ns"].as_u64().unwrap()),
        "write" => {
            let path = out.join(s("path"));
            std::fs::write(&path, s("text")).unwrap();
            set_mtime(&path, op["mtime_ns"].as_u64().unwrap());
        }
        "sql" => sql(s("sql")),
        other => panic!("unknown op {other}"),
    }
}

/// Puts the library back into its initial state when dropped.
struct Reset<'a> {
    out: &'a Path,
    ops: &'a [Value],
}

impl Reset<'_> {
    fn run(&self) {
        for op in self.ops {
            apply_op(self.out, op, &mut |_| unreachable!("no SQL in reset"));
        }
    }
}

impl Drop for Reset<'_> {
    fn drop(&mut self) {
        self.run();
    }
}

/// A row as Python's `sqlite3` returns it: ints, floats, text or null.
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

fn thumbnails(dir: &Path) -> BTreeMap<String, String> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for e in entries.flatten() {
            let path = e.path();
            if path.is_dir() {
                walk(base, &path, out);
            } else if path.extension().is_some_and(|x| x == "jpg") {
                let rel = path
                    .strip_prefix(base)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                let hash = Sha256::digest(std::fs::read(&path).unwrap());
                let hex: String = hash.iter().map(|b| format!("{b:02x}")).collect();
                out.insert(rel, hex);
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out);
    out
}

fn settings(config: &Value, library: &str, overrides: &Value, data_dir: &Path) -> AppSettings {
    let mut tree = config.clone();
    tree["general"]["media_dirs"] = json!([{"path": library, "read_only": true}]);
    for (k, v) in overrides.as_object().unwrap() {
        tree["scan"][k] = v.clone();
    }
    let map = serde_json::from_value(tree).unwrap();
    settings_from_mapping(map, &RuntimeEnv::isolated(os_app_config_dir()), data_dir).unwrap()
}

/// F358: Rust stores the displayed size of photos with EXIF orientation
/// 5–8, Python the stored one; undo the swap for those files only.
fn displayed_as_python(what: &str, row: &Value) -> Value {
    let mut row = row.clone();
    let quarter_turn = what == "media"
        && row["duration"].is_null()
        && row["path"].as_str().is_some_and(|path| {
            omoide_media::decode::open_image(Path::new(path))
                .is_ok_and(|image| (5..=8).contains(&image.orientation()))
        });
    if quarter_turn {
        let (w, h) = (row["width"].clone(), row["height"].clone());
        row["width"] = h;
        row["height"] = w;
    }
    row
}

#[derive(Default)]
struct Report {
    failures: Vec<String>,
}

impl Report {
    fn rows(&mut self, step: &str, what: &str, got: &[Value], want: &Value) {
        let want = want.as_array().unwrap();
        if got.len() != want.len() {
            self.failures.push(format!(
                "{step}: {what}: {} rows, Python {}",
                got.len(),
                want.len()
            ));
        }
        for (g, w) in got.iter().zip(want) {
            let g = &displayed_as_python(what, g);
            if g != w {
                let keys: Vec<String> = w
                    .as_object()
                    .unwrap()
                    .iter()
                    .filter(|(k, v)| g.get(k.as_str()) != Some(*v))
                    .map(|(k, v)| {
                        format!(
                            "{k}: {} vs Python {v}",
                            g.get(k.as_str()).unwrap_or(&Value::Null)
                        )
                    })
                    .collect();
                self.failures.push(format!(
                    "{step}: {what} {}: {}",
                    w.get("id").or(w.get("media_id")).unwrap_or(&Value::Null),
                    keys.join("; ")
                ));
            }
        }
    }
}

#[test]
#[ignore = "scans the fixture library; run with --ignored"]
fn scan_matches_python() {
    let Some(root) = fixtures_dir() else { return };
    let out = root.join("out/scan");
    let Ok(meta) = std::fs::read_to_string(out.join("scan.json")) else {
        eprintln!("SKIP: out/scan missing (dump_scan_fixtures.py)");
        return;
    };
    let meta: Value = serde_json::from_str(&meta).unwrap();
    let library = meta["library"].as_str().unwrap().to_string();
    assert_eq!(
        std::fs::canonicalize(&library).unwrap(),
        std::fs::canonicalize(out.join("library")).unwrap(),
        "the library must be the fixture's own"
    );
    let reset = Reset {
        out: &out,
        ops: meta["reset"].as_array().unwrap(),
    };
    reset.run();

    let data_dir = tempfile::tempdir().unwrap();
    let ffmpeg: PathBuf = ensure_ffmpeg_available(None, data_dir.path()).expect("ffmpeg");
    let base = settings(&meta["config"], &library, &json!({}), data_dir.path());
    std::fs::create_dir_all(base.general.thumb_dir()).unwrap();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let pool: SqlitePool = rt
        .block_on(omoide_db::connect(&base.general.database_path()))
        .unwrap();
    rt.block_on(omoide_db::prepare_database(&pool, 512))
        .unwrap();
    let thumb_dir = base.general.thumb_dir();

    let query = |sql: &'static str| -> Vec<Value> {
        rt.block_on(async {
            sqlx::query(sql)
                .fetch_all(&pool)
                .await
                .unwrap()
                .iter()
                .map(row_json)
                .collect()
        })
    };

    let mut report = Report::default();
    for step in meta["steps"].as_array().unwrap() {
        let name = step["name"].as_str().unwrap();
        for op in step["ops"].as_array().unwrap() {
            apply_op(&out, op, &mut |sql| {
                rt.block_on(sqlx::query(sqlx::AssertSqlSafe(sql.to_string())).execute(&pool))
                    .unwrap();
            });
        }
        let ctx = Context {
            settings: Arc::new(settings(
                &meta["config"],
                &library,
                &step["settings"],
                data_dir.path(),
            )),
            ffmpeg: Some(ffmpeg.clone()),
        };
        let started = Instant::now();
        for (task_type, want) in step["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .zip(step["tasks_run"].as_array().unwrap())
        {
            let task_type = task_type.as_str().unwrap();
            let id = rt.block_on(async {
                let mut c = pool.acquire().await.unwrap();
                tasks::create(&mut c, task_type).await.unwrap()
            });
            let mut s = Session::open(rt.handle().clone(), pool.clone()).unwrap();
            std::thread::scope(|scope| {
                scope
                    .spawn(|| match task_type {
                        "scan" => run_scan(&mut s, &ctx, &id).unwrap(),
                        _ => {
                            clean_missing_files(&mut s, &ctx, &id).unwrap();
                        }
                    })
                    .join()
                    .unwrap();
            });
            drop(s);
            let row = rt.block_on(async {
                let mut c = pool.acquire().await.unwrap();
                tasks::get(&mut c, &id).await.unwrap().unwrap()
            });
            let failures: Vec<Value> = get_task_failures(&id)
                .into_iter()
                .map(|f| json!({"path": f.path, "reason": f.reason}))
                .collect();
            let got = json!({
                "task_type": row.task_type,
                "status": row.status,
                "total": row.total,
                "processed": row.processed,
                "failures": failures,
            });
            if &got != want {
                report
                    .failures
                    .push(format!("{name}: task {got} vs Python {want}"));
            }
        }
        println!("{name}: {:.1} s", started.elapsed().as_secs_f64());
        report.rows(name, "media", &query(MEDIA_SQL), &step["media"]);
        report.rows(name, "exifdata", &query(EXIF_SQL), &step["exif"]);
        report.rows(name, "tag", &query(TAG_SQL), &step["tags"]);
        report.rows(name, "mediataglink", &query(LINK_SQL), &step["links"]);
        let got = thumbnails(&thumb_dir);
        let want: BTreeMap<String, String> =
            serde_json::from_value(step["thumbnails"].clone()).unwrap();
        for (rel, hash) in &want {
            match got.get(rel) {
                None => report
                    .failures
                    .push(format!("{name}: thumbnail {rel} missing")),
                Some(h) if h != hash => {
                    report
                        .failures
                        .push(format!("{name}: thumbnail {rel} differs"));
                }
                _ => {}
            }
        }
        for rel in got.keys().filter(|k| !want.contains_key(*k)) {
            report
                .failures
                .push(format!("{name}: extra thumbnail {rel}"));
        }
        println!(
            "{name}: {} media, {} thumbnails",
            step["media"].as_array().unwrap().len(),
            want.len()
        );
    }
    rt.block_on(pool.close());
    drop(reset);

    for f in report.failures.iter().take(60) {
        println!("FAIL {f}");
    }
    assert!(
        report.failures.is_empty(),
        "{} differences",
        report.failures.len()
    );
}
