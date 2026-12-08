//! P3-9: video conversion against Python (`out/conversion/` from
//! `dump_conversion_fixtures.py`).
//!
//! Replays each step and compares the task row, the recorded failures
//! (ffmpeg's stderr tail by its exit code and last line, since the 2000
//! characters before it shift with the path lengths), the `converted/`
//! folder and the library (names, sizes, stream codecs: same ffmpeg, same
//! bytes) and the video media rows (paths with `{LIB}`).
//!
//! `cargo test -p parity --release --test conversion -- --ignored --nocapture`

use std::path::Path;
use std::sync::Arc;

use omoide_config::{
    AppSettings, RuntimeEnv, VideoConversionMode, os_app_config_dir, settings_from_mapping,
};
use omoide_db::repo::tasks;
use omoide_media::ffmpeg::ensure_ffmpeg_available;
use omoide_media::probe::{FFPROBE_TIMEOUT, ffprobe_json};
use omoide_tasks::conversion::{run_convert_media, run_convert_unplayable_videos};
use omoide_tasks::processor::Context;
use omoide_tasks::session::Session;
use omoide_tasks::state::get_task_failures;
use parity::fixtures_dir;
use serde_json::{Value, json};

fn settings(
    config: &Value,
    lib: &Path,
    writable: bool,
    mode: &Value,
    data_dir: &Path,
) -> AppSettings {
    let mut tree = config.clone();
    tree["general"]["media_dirs"] = json!([{"path": lib, "read_only": !writable}]);
    tree["video"] = json!({"auto_convert": mode});
    let map = serde_json::from_value(tree).unwrap();
    settings_from_mapping(map, &RuntimeEnv::isolated(os_app_config_dir()), data_dir).unwrap()
}

fn listing(folder: &Path) -> Value {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return json!([]);
    };
    let mut files: Vec<_> = entries.flatten().map(|e| e.path()).collect();
    files.sort_by_key(|p| p.file_name().unwrap().to_string_lossy().into_owned());
    Value::Array(
        files
            .iter()
            .map(|p| {
                let streams: Vec<Value> = ffprobe_json(p, FFPROBE_TIMEOUT)
                    .and_then(|j| j.get("streams").cloned())
                    .and_then(|s| s.as_array().cloned())
                    .unwrap_or_default()
                    .iter()
                    .map(|s| json!([s["codec_type"], s["codec_name"]]))
                    .collect();
                json!([
                    p.file_name().unwrap().to_string_lossy(),
                    std::fs::metadata(p).unwrap().len(),
                    streams
                ])
            })
            .collect(),
    )
}

/// Equal, or both ffmpeg failures with the same exit code and last line.
fn same_reason(got: &str, want: &str) -> bool {
    if got == want {
        return true;
    }
    let head = |s: &str| s.split_once("): ").map(|(h, _)| h.to_string());
    let last = |s: &str| s.trim_end().lines().last().map(str::to_owned);
    got.starts_with("ffmpeg failed (exit ") && head(got) == head(want) && last(got) == last(want)
}

/// `..` resolved lexically, like the paths the settings report.
fn clean(p: &Path) -> std::path::PathBuf {
    let mut out = std::path::PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other),
        }
    }
    // CARGO_MANIFEST_DIR may carry a lower-case drive letter; resolved
    // paths have an upper-case one.
    let text = out.to_string_lossy().into_owned();
    match text.as_bytes() {
        [d, b':', ..] if d.is_ascii_lowercase() => {
            format!("{}{}", (*d as char).to_ascii_uppercase(), &text[1..]).into()
        }
        _ => out,
    }
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        std::fs::copy(e.path(), to.join(e.file_name())).unwrap();
    }
}

#[test]
#[ignore = "runs ffmpeg on the conversion fixture; run with --ignored"]
fn conversion_matches_python() {
    let Some(root) = fixtures_dir() else { return };
    let out = root.join("out/conversion");
    let Ok(meta) = std::fs::read_to_string(out.join("conversion.json")) else {
        eprintln!("SKIP: out/conversion missing (dump_conversion_fixtures.py)");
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
    let library = clean(&out.join("library"));
    let mut failures = Vec::new();
    let mut pool = None;
    for step in meta["steps"].as_array().unwrap() {
        let name = step["name"].as_str().unwrap();
        let writable = step["writable"].as_bool().unwrap();
        let lib = if writable {
            let work = dir.path().join("work_library");
            let _ = std::fs::remove_dir_all(&work);
            copy_dir(&library, &work);
            work
        } else {
            library.clone()
        };
        let st = settings(&meta["config"], &lib, writable, &step["mode"], dir.path());
        let converted = st.general.omoide_dir().join("converted");
        if step["fresh"].as_bool().unwrap() || pool.is_none() {
            let _ = std::fs::remove_dir_all(&converted);
            let path = st.general.database_path();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            if let Some(p) = pool.take() {
                rt.block_on(omoide_db::SqlitePool::close(&p));
            }
            for suffix in ["", "-wal", "-shm"] {
                let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
            }
            std::fs::copy(out.join("base.db"), &path).unwrap();
            let p = rt.block_on(omoide_db::connect(&path)).unwrap();
            rt.block_on(omoide_db::prepare_database(&p, 512)).unwrap();
            rt.block_on(
                sqlx::query("UPDATE media SET path = replace(path, '{LIB}', ?)")
                    .bind(lib.to_string_lossy())
                    .execute(&p),
            )
            .unwrap();
            pool = Some(p);
        }
        let pool = pool.as_ref().unwrap();
        let ctx = Context {
            settings: Arc::new(st),
            ffmpeg: Some(ffmpeg.clone()),
        };
        let mode: VideoConversionMode = serde_json::from_value(step["mode"].clone()).unwrap();
        let single = step["run"] == "single";
        let task_type = if single {
            "convert_media"
        } else {
            "convert_videos"
        };
        let mut s = Session::open(rt.handle().clone(), pool.clone()).unwrap();
        let id = s
            .run(move |c| Box::pin(async move { tasks::create(c, task_type).await }))
            .unwrap();
        let started = std::time::Instant::now();
        if single {
            run_convert_media(&mut s, &ctx, &id, step["media_id"].as_i64().unwrap(), mode).unwrap();
        } else {
            run_convert_unplayable_videos(&mut s, &ctx, &id, None).unwrap();
        }
        let elapsed = started.elapsed();
        drop(s);
        let unlib = |v: &str| v.replace(&*lib.to_string_lossy(), "{LIB}");
        let (tt, status, total, processed): (String, String, i64, i64) = rt
            .block_on(
                sqlx::query_as(
                    "SELECT task_type, status, total, processed FROM processingtask WHERE id = ?",
                )
                .bind(&id)
                .fetch_one(pool),
            )
            .unwrap();
        let task =
            json!({"task_type": tt, "status": status, "total": total, "processed": processed});
        let want = &step["state"];
        if task != step["task_row"] {
            failures.push(format!(
                "{name}: task {task} vs Python {}",
                step["task_row"]
            ));
        }
        let got_failures: Vec<(String, String)> = get_task_failures(&id)
            .into_iter()
            .map(|f| (unlib(&f.path), unlib(&f.reason)))
            .collect();
        let want_failures = want["failures"].as_array().unwrap();
        let failures_match = got_failures.len() == want_failures.len()
            && got_failures.iter().zip(want_failures).all(|((p, r), w)| {
                p == w[0].as_str().unwrap() && same_reason(r, w[1].as_str().unwrap())
            });
        if !failures_match {
            failures.push(format!(
                "{name}: failures {got_failures:?} vs Python {want_failures:?}"
            ));
        }
        let media: Vec<(i64, String, String, i64)> = rt
            .block_on(
                sqlx::query_as(
                    "SELECT id, path, filename, size FROM media WHERE duration IS NOT NULL ORDER BY id",
                )
                .fetch_all(pool),
            )
            .unwrap();
        let media = Value::Array(
            media
                .into_iter()
                .map(|(i, p, f, sz)| json!({"id": i, "path": unlib(&p), "filename": f, "size": sz}))
                .collect(),
        );
        for (part, got) in [
            ("converted", listing(&converted)),
            ("library", listing(&lib)),
            ("media", media),
        ] {
            if got != want[part] {
                failures.push(format!("{name}: {part} {got} vs Python {}", want[part]));
            }
        }
        println!(
            "{name}: task {task}, {} failures; {elapsed:.2?}",
            got_failures.len()
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
