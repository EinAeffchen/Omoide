//! P3-9: person media export against Python (`out/export/` from
//! `dump_export_fixtures.py`): the task rows, the recorded skips, the
//! destination and library listings (names, sizes) and the media rows
//! (moved paths with `{LIB}`/`{DEST}`).
//!
//! `cargo test -p parity --release --test export -- --ignored --nocapture`

use std::path::{Path, PathBuf};
use std::sync::Arc;

use omoide_config::{RuntimeEnv, os_app_config_dir, settings_from_mapping};
use omoide_db::repo::tasks;
use omoide_tasks::export::{ExportMode, run_person_media_export};
use omoide_tasks::processor::Context;
use omoide_tasks::session::Session;
use omoide_tasks::state::get_task_failures;
use parity::fixtures_dir;
use serde_json::{Value, json};

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        std::fs::copy(e.path(), to.join(e.file_name())).unwrap();
    }
}

fn listing(folder: &Path) -> Value {
    let mut files: Vec<PathBuf> = std::fs::read_dir(folder)
        .map(|r| r.flatten().map(|e| e.path()).collect())
        .unwrap_or_default();
    files.sort_by_key(|p| p.file_name().unwrap().to_string_lossy().into_owned());
    Value::Array(
        files
            .iter()
            .map(|p| {
                json!([
                    p.file_name().unwrap().to_string_lossy(),
                    std::fs::metadata(p).unwrap().len()
                ])
            })
            .collect(),
    )
}

/// `..` resolved and an upper-case drive, like resolved paths.
fn clean(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other),
        }
    }
    let text = out.to_string_lossy().into_owned();
    match text.as_bytes() {
        [d, b':', ..] if d.is_ascii_lowercase() => {
            format!("{}{}", (*d as char).to_ascii_uppercase(), &text[1..]).into()
        }
        _ => out,
    }
}

#[test]
#[ignore = "copies and moves fixture files; run with --ignored"]
fn export_matches_python() {
    let Some(root) = fixtures_dir() else { return };
    let out = clean(&root.join("out/export"));
    let Ok(meta) = std::fs::read_to_string(out.join("export.json")) else {
        eprintln!("SKIP: out/export missing (dump_export_fixtures.py)");
        return;
    };
    let meta: Value = serde_json::from_str(&meta).unwrap();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut failures = Vec::new();
    for (n, step) in meta["steps"].as_array().unwrap().iter().enumerate() {
        let name = step["name"].as_str().unwrap();
        let writable = step["writable"].as_bool().unwrap();
        let work = clean(&dir.path().join(format!("work{n}")));
        let dest = work.join("dest");
        copy_dir(&out.join("dest_seed"), &dest);
        let lib = if writable {
            let lib = work.join("library");
            copy_dir(&out.join("library"), &lib);
            lib
        } else {
            out.join("library")
        };
        let mut tree = meta["config"].clone();
        tree["general"]["media_dirs"] = json!([{"path": lib, "read_only": !writable}]);
        let map = serde_json::from_value(tree).unwrap();
        let st =
            settings_from_mapping(map, &RuntimeEnv::isolated(os_app_config_dir()), &work).unwrap();
        let path = st.general.database_path();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::copy(out.join("base.db"), &path).unwrap();
        let pool = rt.block_on(omoide_db::connect(&path)).unwrap();
        rt.block_on(omoide_db::prepare_database(&pool, 512))
            .unwrap();
        let (lib_s, dest_s) = (
            lib.to_string_lossy().into_owned(),
            dest.to_string_lossy().into_owned(),
        );
        for sql in meta["ops"].as_array().unwrap() {
            let sql = sql
                .as_str()
                .unwrap()
                .replace("{LIB}", &lib_s)
                .replace("{DEST}", &dest_s);
            rt.block_on(sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&pool))
                .unwrap();
        }
        let ctx = Context {
            settings: Arc::new(st),
            ffmpeg: None,
        };
        let mode = if step["mode"] == "move" {
            ExportMode::Move
        } else {
            ExportMode::Copy
        };
        let mut s = Session::open(rt.handle().clone(), pool.clone()).unwrap();
        let id = s
            .run(|c| Box::pin(async move { tasks::create(c, "export_person_media").await }))
            .unwrap();
        run_person_media_export(
            &mut s,
            &ctx,
            &id,
            step["person"].as_i64().unwrap(),
            &dest,
            mode,
        )
        .unwrap();
        drop(s);
        let unplace = |v: &str| v.replace(&lib_s, "{LIB}").replace(&dest_s, "{DEST}");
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
        let rows: Vec<(i64, String, String)> = rt
            .block_on(
                sqlx::query_as("SELECT id, path, filename FROM media WHERE id IN (19, 90, 94, 109, 117, 122, 128) ORDER BY id")
                    .fetch_all(&pool),
            )
            .unwrap();
        let got = [
            (
                "failures",
                Value::Array(
                    get_task_failures(&id)
                        .into_iter()
                        .map(|f| json!([f.path, unplace(&f.reason)]))
                        .collect(),
                ),
            ),
            ("dest", listing(&dest)),
            ("library", listing(&lib)),
            (
                "media",
                Value::Array(
                    rows.into_iter()
                        .map(|(i, p, f)| json!({"id": i, "path": unplace(&p), "filename": f}))
                        .collect(),
                ),
            ),
        ];
        let want = &step["state"];
        for (part, value) in got {
            if value != want[part] {
                failures.push(format!("{name}: {part} {value} vs Python {}", want[part]));
            }
        }
        println!(
            "{name}: task {task}, {} failures",
            want["failures"].as_array().unwrap().len()
        );
        rt.block_on(pool.close());
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
