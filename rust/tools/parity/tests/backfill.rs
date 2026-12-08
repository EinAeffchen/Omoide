//! P3-9: the face backfills against Python (`out/backfill/` from
//! `dump_backfill_fixtures.py`): the task rows, every re-rated face's
//! `det_score`/`frontality` (ONNX scores within 1e-4, frontality within
//! 1e-3) and every video face's timestamp (exact).
//!
//! `cargo test -p parity --features omoide-ml/load-dynamic --release --test backfill -- --ignored --nocapture`

use std::path::Path;
use std::sync::Arc;

use omoide_config::{RuntimeEnv, os_app_config_dir, settings_from_mapping};
use omoide_db::repo::tasks;
use omoide_media::ffmpeg::ensure_ffmpeg_available;
use omoide_tasks::backfill::{run_backfill_face_quality, run_backfill_face_timestamps};
use omoide_tasks::processor::Context;
use omoide_tasks::session::Session;
use parity::fixtures_dir;
use serde_json::{Value, json};

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let target = to.join(e.file_name());
        if e.path().is_dir() {
            copy_tree(&e.path(), &target);
        } else {
            std::fs::copy(e.path(), target).unwrap();
        }
    }
}

#[test]
#[ignore = "runs the face models on the backfill fixture; run with --ignored"]
fn backfill_matches_python() {
    let Some(root) = fixtures_dir() else { return };
    let out = root.join("out/backfill");
    let Ok(meta) = std::fs::read_to_string(out.join("backfill.json")) else {
        eprintln!("SKIP: out/backfill missing (dump_backfill_fixtures.py)");
        return;
    };
    let meta: Value = serde_json::from_str(&meta).unwrap();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let tools = tempfile::tempdir().unwrap();
    let ffmpeg = ensure_ffmpeg_available(None, tools.path()).expect("ffmpeg");
    let dir = tempfile::tempdir().unwrap();
    let map = serde_json::from_value(meta["config"].clone()).unwrap();
    let st =
        settings_from_mapping(map, &RuntimeEnv::isolated(os_app_config_dir()), dir.path()).unwrap();
    let ctx = Context {
        settings: Arc::new(st),
        ffmpeg: Some(ffmpeg),
    };
    copy_tree(
        &root.join("out/processing/faces/thumbnails"),
        &ctx.thumb_dir(),
    );
    let mut failures = Vec::new();
    for (n, step) in meta["steps"].as_array().unwrap().iter().enumerate() {
        let name = step["name"].as_str().unwrap();
        let path = dir.path().join(format!("step{n}.db"));
        std::fs::copy(out.join("base.db"), &path).unwrap();
        let pool = rt.block_on(omoide_db::connect(&path)).unwrap();
        rt.block_on(omoide_db::prepare_database(&pool, 512))
            .unwrap();
        for sql in step["ops"].as_array().unwrap() {
            rt.block_on(
                sqlx::query(sqlx::AssertSqlSafe(sql.as_str().unwrap().to_string())).execute(&pool),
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
            "backfill_face_quality" => run_backfill_face_quality(&mut s, &ctx, &id).unwrap(),
            "backfill_face_timestamps" => run_backfill_face_timestamps(&mut s, &ctx, &id).unwrap(),
            other => panic!("unknown task {other}"),
        }
        let elapsed = started.elapsed();
        drop(s);
        let (tt, status, total, processed): (String, String, i64, i64) = rt
            .block_on(
                sqlx::query_as(
                    "SELECT task_type, status, total, processed FROM processingtask WHERE id = ?",
                )
                .bind(&id)
                .fetch_one(&pool),
            )
            .unwrap();
        let task =
            json!({"task_type": tt, "status": status, "total": total, "processed": processed});
        if task != step["task_row"] {
            failures.push(format!(
                "{name}: task {task} vs Python {}",
                step["task_row"]
            ));
        }
        let want = step["faces"].as_array().unwrap();
        let (mut max_score, mut max_front, mut differ) = (0f64, 0f64, 0usize);
        if name == "quality" {
            let got: Vec<(i64, Option<f64>, Option<f64>)> = rt
                .block_on(
                    sqlx::query_as(sqlx::AssertSqlSafe(
                        step["select"].as_str().unwrap().to_string(),
                    ))
                    .fetch_all(&pool),
                )
                .unwrap();
            assert_eq!(got.len(), want.len());
            for ((fid, score, front), w) in got.iter().zip(want) {
                let (ws, wf) = (w["det_score"].as_f64(), w["frontality"].as_f64());
                let (Some(g), Some(ws), Some(f), Some(wf)) = (*score, ws, *front, wf) else {
                    failures.push(format!(
                        "face {fid}: ({score:?}, {front:?}) vs Python ({ws:?}, {wf:?})"
                    ));
                    continue;
                };
                max_score = max_score.max((g - ws).abs());
                max_front = max_front.max((f - wf).abs());
                if (g - ws).abs() > 1e-4 || (f - wf).abs() > 1e-3 {
                    differ += 1;
                    failures.push(format!("face {fid}: ({g}, {f}) vs Python ({ws}, {wf})"));
                }
            }
        } else {
            let got: Vec<(i64, Option<f64>)> = rt
                .block_on(
                    sqlx::query_as(sqlx::AssertSqlSafe(
                        step["select"].as_str().unwrap().to_string(),
                    ))
                    .fetch_all(&pool),
                )
                .unwrap();
            assert_eq!(got.len(), want.len());
            for ((fid, ts), w) in got.iter().zip(want) {
                if *ts != w["timestamp"].as_f64() {
                    differ += 1;
                    failures.push(format!(
                        "face {fid}: timestamp {ts:?} vs Python {}",
                        w["timestamp"]
                    ));
                }
            }
        }
        println!(
            "{name}: task {task}, {} faces, {differ} differ (max |Δscore| {max_score:.2e}, |Δfrontality| {max_front:.2e}); {elapsed:.2?}",
            want.len()
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
