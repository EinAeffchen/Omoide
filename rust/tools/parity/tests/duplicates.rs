//! P3-9: duplicate detection with hash generation against Python
//! (`out/duplicates/` from `dump_duplicates_fixtures.py`).
//!
//! Replays each step (fresh copies of `base.db` where Python started
//! fresh) and compares exactly: the task row, every media's `phash`
//! (regenerated ones included), `duplicategroup` ids, `duplicatemedia`
//! and the blacklist, for `keep` (twice, merging groups), `remove`,
//! `blacklist`, `remove` with `smallest` and `delete` on a read-only
//! library (nothing deleted).
//!
//! `cargo test -p parity --features omoide-ml/load-dynamic --release --test duplicates -- --ignored --nocapture`

use std::path::Path;
use std::sync::Arc;

use omoide_config::{AppSettings, RuntimeEnv, os_app_config_dir, settings_from_mapping};
use omoide_db::SqlitePool;
use omoide_db::repo::tasks;
use omoide_media::ffmpeg::ensure_ffmpeg_available;
use omoide_tasks::duplicates::run_duplicate_detection;
use omoide_tasks::processor::Context;
use omoide_tasks::session::Session;
use parity::fixtures_dir;
use serde_json::{Value, json};
use sqlx::{Column, Row, TypeInfo, ValueRef};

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

fn settings(config: &Value, rules: &Value, data_dir: &Path) -> AppSettings {
    let mut tree = config.clone();
    tree["duplicates"] = rules.clone();
    let map = serde_json::from_value(tree).unwrap();
    settings_from_mapping(map, &RuntimeEnv::isolated(os_app_config_dir()), data_dir).unwrap()
}

#[test]
#[ignore = "hashes fixture media; run with --ignored"]
fn duplicates_match_python() {
    let Some(root) = fixtures_dir() else { return };
    let out = root.join("out/duplicates");
    let Ok(meta) = std::fs::read_to_string(out.join("duplicates.json")) else {
        eprintln!("SKIP: out/duplicates missing (dump_duplicates_fixtures.py)");
        return;
    };
    let meta: Value = serde_json::from_str(&meta).unwrap();
    let threshold = meta["threshold"].as_i64().unwrap();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut failures = Vec::new();
    let mut current: Option<(tempfile::TempDir, SqlitePool)> = None;
    let tools = tempfile::tempdir().unwrap();
    let ffmpeg = ensure_ffmpeg_available(None, tools.path()).expect("ffmpeg");
    for step in meta["steps"].as_array().unwrap() {
        let name = step["name"].as_str().unwrap();
        if step["fresh"].as_bool().unwrap() || current.is_none() {
            let dir = tempfile::tempdir().unwrap();
            let st = settings(&meta["config"], &step["settings"], dir.path());
            let path = st.general.database_path();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::copy(out.join("base.db"), &path).unwrap();
            let pool = rt.block_on(omoide_db::connect(&path)).unwrap();
            rt.block_on(omoide_db::prepare_database(&pool, 512))
                .unwrap();
            current = Some((dir, pool));
        }
        let (dir, pool) = current.as_ref().unwrap();
        let ctx = Context {
            settings: Arc::new(settings(&meta["config"], &step["settings"], dir.path())),
            ffmpeg: Some(ffmpeg.clone()),
        };
        std::fs::create_dir_all(ctx.thumb_dir()).unwrap();
        for sql in step["ops"].as_array().unwrap() {
            rt.block_on(
                sqlx::query(sqlx::AssertSqlSafe(sql.as_str().unwrap().to_string())).execute(pool),
            )
            .unwrap();
        }
        let mut s = Session::open(rt.handle().clone(), pool.clone()).unwrap();
        let id = s
            .run(|c| Box::pin(async move { tasks::create(c, "find_duplicates").await }))
            .unwrap();
        std::thread::scope(|scope| {
            scope
                .spawn(|| run_duplicate_detection(&mut s, &ctx, &id, threshold).unwrap())
                .join()
                .unwrap()
        });
        drop(s);
        let query = |sql: &str| -> Vec<Value> {
            rt.block_on(sqlx::query(sqlx::AssertSqlSafe(sql.to_string())).fetch_all(pool))
                .unwrap()
                .iter()
                .map(row_json)
                .collect()
        };
        let task = query(&format!(
            "SELECT task_type, status, total, processed FROM processingtask WHERE id = '{id}'"
        ))
        .remove(0);
        if task != step["task"] {
            failures.push(format!("{name}: task {task} vs Python {}", step["task"]));
        }
        let want = &step["state"];
        let column = |rows: Vec<Value>, key: &str| -> Value {
            Value::Array(rows.into_iter().map(|r| r[key].clone()).collect())
        };
        let got = [
            (
                "media",
                Value::Array(query("SELECT id, phash FROM media ORDER BY id")),
            ),
            (
                "duplicategroup",
                column(query("SELECT id FROM duplicategroup ORDER BY id"), "id"),
            ),
            (
                "duplicatemedia",
                Value::Array(query(
                    "SELECT group_id, media_id FROM duplicatemedia ORDER BY group_id, media_id",
                )),
            ),
            (
                "blacklist",
                column(query("SELECT path FROM blacklist ORDER BY path"), "path"),
            ),
        ];
        for (table, rows) in got {
            if rows != want[table] {
                let (g, w) = (rows.as_array().unwrap(), want[table].as_array().unwrap());
                let diffs: Vec<String> = g
                    .iter()
                    .zip(w)
                    .filter(|(a, b)| a != b)
                    .take(4)
                    .map(|(a, b)| format!("{a} vs Python {b}"))
                    .collect();
                failures.push(format!(
                    "{name}: {table}: {} rows (Python {}); {}",
                    g.len(),
                    w.len(),
                    diffs.join(" | ")
                ));
            }
        }
        println!(
            "{name}: task {task}, {} groups, {} members",
            want["duplicategroup"].as_array().unwrap().len(),
            want["duplicatemedia"].as_array().unwrap().len()
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
