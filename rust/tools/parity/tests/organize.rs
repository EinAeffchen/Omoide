//! P3-9: `geocode_places` and `build_events` against Python
//! (`out/organize/` from `dump_organize_fixtures.py`).
//!
//! Replays each step (fresh copies of `base.db` where Python started
//! fresh) and compares exactly: the task row, `exifdata` city/country,
//! every `event` row (ids, titles, carried custom titles, start/end as
//! stored, counts, covers) and `eventmedialink`.
//!
//! `cargo test -p parity --release --test organize -- --ignored --nocapture`

use std::path::Path;
use std::sync::Arc;

use omoide_config::{AppSettings, RuntimeEnv, os_app_config_dir, settings_from_mapping};
use omoide_db::SqlitePool;
use omoide_db::repo::tasks;
use omoide_ml::geocode::Geocoder;
use omoide_tasks::organize::{run_build_events, run_geocode_places};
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

fn settings(config: &Value, events: &Value, data_dir: &Path) -> AppSettings {
    let mut tree = config.clone();
    tree["events"] = events.clone();
    let map = serde_json::from_value(tree).unwrap();
    settings_from_mapping(map, &RuntimeEnv::isolated(os_app_config_dir()), data_dir).unwrap()
}

#[test]
#[ignore = "replays the organize fixture; run with --ignored"]
fn organize_matches_python() {
    let Some(root) = fixtures_dir() else { return };
    let out = root.join("out/organize");
    let Ok(meta) = std::fs::read_to_string(out.join("organize.json")) else {
        eprintln!("SKIP: out/organize missing (dump_organize_fixtures.py)");
        return;
    };
    let meta: Value = serde_json::from_str(&meta).unwrap();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut failures = Vec::new();
    let mut ties = 0;
    let mut current: Option<(tempfile::TempDir, SqlitePool)> = None;
    for step in meta["steps"].as_array().unwrap() {
        let name = step["name"].as_str().unwrap();
        if step["fresh"].as_bool().unwrap() || current.is_none() {
            let dir = tempfile::tempdir().unwrap();
            let st = settings(&meta["config"], &step["events"], dir.path());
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
            settings: Arc::new(settings(&meta["config"], &step["events"], dir.path())),
            ffmpeg: None,
        };
        for sql in step["ops"].as_array().unwrap() {
            rt.block_on(
                sqlx::query(sqlx::AssertSqlSafe(sql.as_str().unwrap().to_string())).execute(pool),
            )
            .unwrap();
        }
        let task_type = step["task"].as_str().unwrap().to_string();
        let mut s = Session::open(rt.handle().clone(), pool.clone()).unwrap();
        let tt = task_type.clone();
        let id = s
            .run(move |c| Box::pin(async move { tasks::create(c, &tt).await }))
            .unwrap();
        let started = std::time::Instant::now();
        match task_type.as_str() {
            "geocode_places" => run_geocode_places(&mut s, &id).unwrap(),
            "build_events" => run_build_events(&mut s, &ctx, &id).unwrap(),
            other => panic!("unknown task {other}"),
        }
        let elapsed = started.elapsed();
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
        if task != step["task_row"] {
            failures.push(format!(
                "{name}: task {task} vs Python {}",
                step["task_row"]
            ));
        }
        let want = &step["state"];
        let got = [
            (
                "exifdata",
                query("SELECT id, city, country FROM exifdata ORDER BY id"),
            ),
            (
                "event",
                query(
                    "SELECT id, title, title_is_custom, start_at, end_at, media_count, cover_media_id \
                     FROM event ORDER BY id",
                ),
            ),
            (
                "eventmedialink",
                query("SELECT event_id, media_id FROM eventmedialink ORDER BY event_id, media_id"),
            ),
        ];
        for (table, mut rows) in got {
            let w = want[table].as_array().unwrap();
            if table == "exifdata" && rows.len() == w.len() {
                // F128: equal-distance places (identical coordinates) go to
                // the lowest CSV row in Rust, to cKDTree's leaf order in
                // Python; take Python's when it sits on the same spot.
                for (g, p) in rows.iter_mut().zip(w) {
                    if g != p && geocode_tie(&rt, pool, g, p) {
                        *g = p.clone();
                        ties += 1;
                    }
                }
            }
            if &rows != w {
                let diffs: Vec<String> = rows
                    .iter()
                    .zip(w)
                    .filter(|(a, b)| a != b)
                    .take(4)
                    .map(|(a, b)| format!("{a} vs Python {b}"))
                    .collect();
                failures.push(format!(
                    "{name}: {table}: {} rows (Python {}); {}",
                    rows.len(),
                    w.len(),
                    diffs.join(" | ")
                ));
            }
        }
        println!(
            "{name}: task {task}, {} events, {} links; {elapsed:.2?}",
            want["event"].as_array().unwrap().len(),
            want["eventmedialink"].as_array().unwrap().len()
        );
    }
    println!(
        "{ties} exif rows (summed over steps) took the other of two places at identical coordinates (F128)"
    );
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Rust's row `got` and Python's `want` name two dataset places at the same
/// coordinates, the one Rust found nearest to the row's location.
fn geocode_tie(rt: &tokio::runtime::Runtime, pool: &SqlitePool, got: &Value, want: &Value) -> bool {
    let (lat, lon): (f64, f64) = rt
        .block_on(
            sqlx::query_as("SELECT lat, lon FROM exifdata WHERE id = ?")
                .bind(got["id"].as_i64().unwrap())
                .fetch_one(pool),
        )
        .unwrap();
    let geocoder = Geocoder::shared().unwrap();
    let chosen = geocoder.search(lat, lon);
    if got["city"].as_str() != Some(chosen.name.as_str()) {
        return false;
    }
    geocoder.places().iter().any(|p| {
        p.lat == chosen.lat
            && p.lon == chosen.lon
            && Some(p.name.as_str()) == want["city"].as_str()
            && Some(p.cc.as_str()) == want["country"].as_str()
    })
}
