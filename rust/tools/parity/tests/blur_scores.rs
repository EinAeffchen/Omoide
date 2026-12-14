//! P3-9: the `compute_blur_scores` task against Python (`out/blur_scores/` from
//! `dump_blur_fixtures.py`): every media's `laplacian_score` (thumbnail
//! for even ids, the original otherwise, -1 when neither decodes) and the
//! task's status and counts.
//!
//! `cargo test -p parity --features omoide-ml/load-dynamic --release --test blur_scores -- --ignored --nocapture`

use std::sync::Arc;

use omoide_config::{RuntimeEnv, os_app_config_dir, settings_from_mapping};
use omoide_db::repo::tasks;
use omoide_tasks::blur_scores::compute_blur_scores;
use omoide_tasks::processor::Context;
use omoide_tasks::session::Session;
use parity::fixtures_dir;
use serde_json::Value;

#[test]
#[ignore = "decodes fixture media; run with --ignored"]
fn blur_scores_match_python() {
    let Some(root) = fixtures_dir() else { return };
    let out = root.join("out/blur_scores");
    let Ok(meta) = std::fs::read_to_string(out.join("blur.json")) else {
        eprintln!("SKIP: out/blur_scores missing (dump_blur_fixtures.py)");
        return;
    };
    let meta: Value = serde_json::from_str(&meta).unwrap();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let map = serde_json::from_value(meta["config"].clone()).unwrap();
    let st =
        settings_from_mapping(map, &RuntimeEnv::isolated(os_app_config_dir()), dir.path()).unwrap();
    let path = st.general.database_path();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::copy(out.join("base.db"), &path).unwrap();
    let ctx = Context {
        settings: Arc::new(st),
        ffmpeg: None,
    };
    let thumbs = ctx.thumb_dir();
    for entry in walk(&out.join("thumbnails")) {
        let rel = entry.strip_prefix(out.join("thumbnails")).unwrap();
        let target = thumbs.join(rel);
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::copy(&entry, target).unwrap();
    }
    let pool = rt.block_on(omoide_db::connect(&path)).unwrap();
    rt.block_on(omoide_db::prepare_database(&pool, 512))
        .unwrap();
    let mut s = Session::open(rt.handle().clone(), pool.clone()).unwrap();
    let id = s
        .run(|c| Box::pin(async move { tasks::create(c, "compute_blur_scores").await }))
        .unwrap();
    let started = std::time::Instant::now();
    compute_blur_scores(&mut s, &ctx, &id).unwrap();
    let elapsed = started.elapsed();
    drop(s);

    let mut failures = Vec::new();
    let (task_type, status, total, processed): (String, String, i64, i64) = rt
        .block_on(
            sqlx::query_as(
                "SELECT task_type, status, total, processed FROM processingtask WHERE id = ?",
            )
            .bind(&id)
            .fetch_one(&pool),
        )
        .unwrap();
    let task = serde_json::json!({"task_type": task_type, "status": status, "total": total, "processed": processed});
    if task != meta["task"] {
        failures.push(format!("task {task} vs Python {}", meta["task"]));
    }
    let rows: Vec<(i64, Option<f64>)> = rt
        .block_on(
            sqlx::query_as("SELECT id, laplacian_score FROM media ORDER BY id").fetch_all(&pool),
        )
        .unwrap();
    let want = meta["media"].as_array().unwrap();
    assert_eq!(rows.len(), want.len());
    let (mut exact, mut max_rel) = (0, 0f64);
    for ((mid, got), w) in rows.iter().zip(want) {
        assert_eq!(*mid, w["id"].as_i64().unwrap());
        let w = w["laplacian_score"].as_f64();
        match (got, w) {
            (Some(g), Some(w)) if g == &w => exact += 1,
            (Some(g), Some(w)) => {
                let rel = (g - w).abs() / w.abs().max(1e-9);
                max_rel = max_rel.max(rel);
                if rel > 1e-5 || (*g < 0.0) != (w < 0.0) {
                    failures.push(format!("media {mid}: {g} vs Python {w}"));
                }
            }
            _ => failures.push(format!("media {mid}: {got:?} vs Python {w:?}")),
        }
    }
    println!(
        "{} media: {exact} exact, max relative difference {max_rel:.2e}; task {task}; {elapsed:.2?}",
        rows.len()
    );
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

fn walk(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(walk(&p))
        } else {
            out.push(p)
        }
    }
    out
}
