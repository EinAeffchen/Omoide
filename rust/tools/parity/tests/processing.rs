//! P3-6: media processing end to end against Python
//! (`out/processing/` from `dump_processing_fixtures.py`).
//!
//! Each run starts from a copy of the database Python started from
//! (`scanned.db`, or `core.db` for the follow-up runs), runs the Rust task
//! with the same settings and compares the result with Python's database:
//! - `media`: processing flags, `processing_error`, missing marks exactly;
//!   `laplacian_score` exactly for photos, within 2 % for videos (frames
//!   are decoded by the ffmpeg CLI instead of OpenCV, F86)
//! - `scene`: start/end times and thumbnail paths exactly
//! - `media_embeddings` / `scene_embeddings`: cosine ≥ 0.9999 (photos) and
//!   ≥ 0.995 (video frames, F86)
//! - `exifdata`: one row per media, flags exactly; the values equal
//!   `out/exif/exif.json`'s `fixed` record (Python with the port's EXIF
//!   fixes) for manifest items
//! - the task row: status, `processed`, `total` (forced runs: `total =
//!   processed`, F108)
//!
//! `cargo test -p parity --features omoide-ml/load-dynamic --release --test processing -- --ignored --nocapture`

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use omoide_config::{
    AppSettings, RuntimeEnv, os_app_config_dir, parse_config_yaml, settings_from_mapping,
};
use omoide_db::SqlitePool;
use omoide_db::repo::tasks;
use omoide_db::vectors::{StoredVector, vector_from_stored};
use omoide_media::ffmpeg::ensure_ffmpeg_available;
use omoide_tasks::media_processing::{
    run_media_processing, run_processors_for_media, run_single_processor,
};
use omoide_tasks::processor::Context;
use omoide_tasks::registry::Registry;
use omoide_tasks::session::Session;
use parity::fixtures_dir;
use serde_json::{Value, json};
use sqlx::Row;

struct Fixture {
    out: PathBuf,
    meta: Value,
    exif: Value,
    config: String,
    ffmpeg: PathBuf,
}

fn settings(fx: &Fixture, overrides: &Value, data_dir: &Path) -> AppSettings {
    let mut map = parse_config_yaml(&fx.config, Path::new("config.yaml")).unwrap();
    // config.yaml has the base settings; the run's overrides go on top.
    let mut tree: Value = serde_json::to_value(&map).unwrap();
    for (section, values) in overrides.as_object().unwrap() {
        let entry = tree
            .as_object_mut()
            .unwrap()
            .entry(section.clone())
            .or_insert_with(|| json!({}));
        for (k, v) in values.as_object().unwrap() {
            entry[k] = v.clone();
        }
    }
    map = serde_json::from_value(tree).unwrap();
    settings_from_mapping(map, &RuntimeEnv::isolated(os_app_config_dir()), data_dir).unwrap()
}

/// A copy of `db` in a fresh data dir, with the pool and the task context.
struct Run {
    _dir: tempfile::TempDir,
    rt: tokio::runtime::Runtime,
    pool: SqlitePool,
    ctx: Context,
}

fn prepare(fx: &Fixture, db: &str, overrides: &Value) -> Run {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("database")).unwrap();
    std::fs::copy(fx.out.join(db), dir.path().join("database/omoide.db")).unwrap();
    let settings = settings(fx, overrides, dir.path());
    std::fs::create_dir_all(settings.general.thumb_dir()).unwrap();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let pool = rt
        .block_on(omoide_db::connect(&settings.general.database_path()))
        .unwrap();
    Run {
        _dir: dir,
        rt,
        pool,
        ctx: Context {
            settings: Arc::new(settings),
            ffmpeg: Some(fx.ffmpeg.clone()),
        },
    }
}

impl Run {
    fn session(&self) -> Session {
        Session::open(self.rt.handle().clone(), self.pool.clone()).unwrap()
    }

    fn new_task(&self, task_type: &str) -> String {
        self.rt.block_on(async {
            let mut conn = self.pool.acquire().await.unwrap();
            tasks::create(&mut conn, task_type).await.unwrap()
        })
    }

    fn task(&self, id: &str) -> tasks::TaskRow {
        self.rt.block_on(async {
            let mut conn = self.pool.acquire().await.unwrap();
            tasks::get(&mut conn, id).await.unwrap().unwrap()
        })
    }
}

/// The comparable state of a database.
#[derive(Debug, Default)]
struct Snapshot {
    /// id → (filename, duration, flags + error + missing)
    media: BTreeMap<i64, (String, Option<f64>, Value)>,
    laplacian: BTreeMap<i64, Option<f64>>,
    /// media id → [(start, end, thumbnail)]
    scenes: BTreeMap<i64, Vec<(f64, f64, Option<String>)>>,
    media_emb: BTreeMap<i64, Vec<f32>>,
    /// (media id, start time bits) → embedding
    scene_emb: BTreeMap<(i64, u64), Vec<f32>>,
    /// media id → rows
    exif: BTreeMap<i64, Vec<Value>>,
}

fn decode(row: &sqlx::sqlite::SqliteRow, col: &str) -> Vec<f32> {
    let blob: Vec<u8> = row.try_get(col).unwrap();
    vector_from_stored(StoredVector::Blob(&blob)).unwrap()
}

/// SQLAlchemy datetime text → Python isoformat.
fn iso(ts: &str) -> String {
    let ts = ts.replace(' ', "T");
    ts.strip_suffix(".000000").map(str::to_owned).unwrap_or(ts)
}

fn snapshot(rt: &tokio::runtime::Runtime, pool: &SqlitePool) -> Snapshot {
    rt.block_on(async {
        let mut s = Snapshot::default();
        for r in sqlx::query(
            "SELECT id, filename, duration, extracted_scenes, faces_extracted, embeddings_created, \
             ran_auto_tagging, processing_error, missing_since, laplacian_score FROM media",
        )
        .fetch_all(pool)
        .await
        .unwrap()
        {
            let id: i64 = r.get("id");
            let flags = json!({
                "extracted_scenes": r.get::<bool, _>("extracted_scenes"),
                "faces_extracted": r.get::<bool, _>("faces_extracted"),
                "embeddings_created": r.get::<bool, _>("embeddings_created"),
                "ran_auto_tagging": r.get::<bool, _>("ran_auto_tagging"),
                "processing_error": r.get::<Option<String>, _>("processing_error"),
                "missing": r.get::<Option<String>, _>("missing_since").is_some(),
            });
            s.media.insert(id, (r.get("filename"), r.get("duration"), flags));
            s.laplacian.insert(id, r.get("laplacian_score"));
        }
        for r in sqlx::query("SELECT media_id, start_time, end_time, thumbnail_path FROM scene ORDER BY id")
            .fetch_all(pool)
            .await
            .unwrap()
        {
            s.scenes
                .entry(r.get("media_id"))
                .or_default()
                .push((r.get("start_time"), r.get("end_time"), r.get("thumbnail_path")));
        }
        for r in sqlx::query("SELECT media_id, embedding FROM media_embeddings")
            .fetch_all(pool)
            .await
            .unwrap()
        {
            s.media_emb.insert(r.get("media_id"), decode(&r, "embedding"));
        }
        for r in sqlx::query(
            "SELECT e.media_id, s.start_time, e.embedding FROM scene_embeddings e JOIN scene s ON s.id = e.scene_id",
        )
        .fetch_all(pool)
        .await
        .unwrap()
        {
            let start: f64 = r.get("start_time");
            s.scene_emb
                .insert((r.get("media_id"), start.to_bits()), decode(&r, "embedding"));
        }
        for r in sqlx::query(
            "SELECT media_id, make, model, timestamp, iso, exposure_time, aperture, focal_length, lat, lon, \
             location_set_manually, extracted FROM exifdata ORDER BY id",
        )
        .fetch_all(pool)
        .await
        .unwrap()
        {
            let ts: Option<String> = r.get("timestamp");
            s.exif.entry(r.get("media_id")).or_default().push(json!({
                "make": r.get::<Option<String>, _>("make"),
                "model": r.get::<Option<String>, _>("model"),
                "timestamp": ts.as_deref().map(iso),
                "iso": r.get::<Option<i64>, _>("iso"),
                "exposure_time": r.get::<Option<String>, _>("exposure_time"),
                "aperture": r.get::<Option<String>, _>("aperture"),
                "focal_length": r.get::<Option<f64>, _>("focal_length"),
                "lat": r.get::<Option<f64>, _>("lat"),
                "lon": r.get::<Option<f64>, _>("lon"),
                "location_set_manually": r.get::<bool, _>("location_set_manually"),
                "extracted": r.get::<bool, _>("extracted"),
            }));
        }
        s
    })
}

fn python_snapshot(fx: &Fixture, db: &str) -> Snapshot {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ref.db");
    std::fs::copy(fx.out.join(db), &path).unwrap();
    let pool = rt.block_on(omoide_db::connect(&path)).unwrap();
    let snap = snapshot(&rt, &pool);
    rt.block_on(pool.close());
    snap
}

fn cosine(a: &[f32], b: &[f32]) -> f64 {
    let dot: f64 = a
        .iter()
        .zip(b)
        .map(|(x, y)| f64::from(*x) * f64::from(*y))
        .sum();
    let na: f64 = a.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>().sqrt();
    let nb: f64 = b.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>().sqrt();
    dot / (na * nb)
}

/// The `exif.json` `fixed` record of a manifest item, in row form.
fn expected_exif(fx: &Fixture, filename: &str) -> Option<Value> {
    let stem = Path::new(filename).file_stem()?.to_str()?;
    let item = fx.exif["items"].get(stem)?;
    let fixed = &item["fixed"];
    let mut want = json!({
        "make": null, "model": null, "timestamp": null, "iso": null, "exposure_time": null,
        "aperture": null, "focal_length": null, "lat": null, "lon": null,
    });
    if let Some(obj) = fixed.as_object() {
        for (k, v) in obj {
            if k == "timestamp_tz" {
                continue;
            }
            want[k] = v.clone();
        }
        if let Some(Value::String(ts)) = want.get("timestamp").cloned() {
            // the stored wall clock of an aware value
            let wall = ts
                .find(['+', 'Z'])
                .or_else(|| ts.rfind('-').filter(|&p| p > 10))
                .map_or(ts.as_str(), |p| &ts[..p]);
            want["timestamp"] = json!(wall);
        }
    }
    Some(want)
}

#[derive(Default)]
struct Report {
    failures: Vec<String>,
    notes: Vec<String>,
}

impl Report {
    fn fail(&mut self, msg: String) {
        self.failures.push(msg);
    }
}

/// `exif_values`: check EXIF values against the fixed records (the run
/// extracted them); otherwise the rows must equal Python's.
fn compare(
    fx: &Fixture,
    run: &str,
    got: &Snapshot,
    want: &Snapshot,
    exif_values: bool,
    r: &mut Report,
) {
    if got.media.keys().collect::<Vec<_>>() != want.media.keys().collect::<Vec<_>>() {
        r.fail(format!("{run}: media ids differ"));
    }
    let (mut photo_min, mut video_min, mut scene_min) = (1f64, 1f64, 1f64);
    let mut blur_video_max = 0f64;
    for (id, (name, duration, want_flags)) in &want.media {
        let Some((_, _, flags)) = got.media.get(id) else {
            continue;
        };
        if flags != want_flags {
            r.fail(format!(
                "{run}: media {id} {name}\n    got  {flags}\n    want {want_flags}"
            ));
        }
        let (g, w) = (got.laplacian[id], want.laplacian[id]);
        match (g, w, duration) {
            (Some(g), Some(w), None) if g != w => {
                r.fail(format!("{run}: {name} laplacian {g} vs {w}"))
            }
            (Some(g), Some(w), Some(_)) => {
                let rel = (g - w).abs() / w.abs().max(1e-9);
                blur_video_max = blur_video_max.max(rel);
                if rel > 0.02 {
                    r.fail(format!("{run}: {name} video laplacian {g} vs {w}"));
                }
            }
            (g, w, _) if g.is_some() != w.is_some() => {
                r.fail(format!("{run}: {name} laplacian {g:?} vs {w:?}"))
            }
            _ => {}
        }
        if got.scenes.get(id) != want.scenes.get(id) {
            r.fail(format!(
                "{run}: {name} scenes\n    got  {:?}\n    want {:?}",
                got.scenes.get(id),
                want.scenes.get(id)
            ));
        }
        match (got.media_emb.get(id), want.media_emb.get(id)) {
            (Some(g), Some(w)) => {
                let c = cosine(g, w);
                if duration.is_some() {
                    video_min = video_min.min(c);
                    if c < 0.995 {
                        r.fail(format!("{run}: {name} video embedding cosine {c:.6}"));
                    }
                } else {
                    photo_min = photo_min.min(c);
                    if c < 0.9999 {
                        r.fail(format!("{run}: {name} embedding cosine {c:.6}"));
                    }
                }
            }
            (None, None) => {}
            (g, w) => r.fail(format!(
                "{run}: {name} embedding present {} vs {}",
                g.is_some(),
                w.is_some()
            )),
        }
        let gx = got.exif.get(id).cloned().unwrap_or_default();
        let wx = want.exif.get(id).cloned().unwrap_or_default();
        let flags_of = |rows: &[Value]| -> Vec<Value> {
            rows.iter()
                .map(|v| json!([v["location_set_manually"], v["extracted"]]))
                .collect()
        };
        if !exif_values {
            if gx != wx {
                r.fail(format!("{run}: {name} exif rows {gx:?} vs {wx:?}"));
            }
        } else if flags_of(&gx) != flags_of(&wx) {
            r.fail(format!("{run}: {name} exif rows {gx:?} vs {wx:?}"));
        } else if let (Some(g), Some(want_values)) = (gx.first(), expected_exif(fx, name)) {
            let mut g = g.clone();
            g.as_object_mut().unwrap().remove("location_set_manually");
            g.as_object_mut().unwrap().remove("extracted");
            if g != want_values {
                r.fail(format!(
                    "{run}: {name} exif\n    got  {g}\n    want {want_values}"
                ));
            }
        }
    }
    if want.scene_emb.keys().ne(got.scene_emb.keys()) {
        r.fail(format!("{run}: scene embedding keys differ"));
    }
    for (key, w) in &want.scene_emb {
        if let Some(g) = got.scene_emb.get(key) {
            scene_min = scene_min.min(cosine(g, w));
        }
    }
    if scene_min < 0.995 {
        r.fail(format!("{run}: scene embedding min cosine {scene_min:.6}"));
    }
    r.notes.push(format!(
        "{run}: {} media, {} scenes, {} embeddings; min cosine photo {photo_min:.6}, video {video_min:.6}, \
         scene {scene_min:.6}; max video blur deviation {:.4} %",
        want.media.len(),
        want.scenes.values().map(Vec::len).sum::<usize>(),
        want.media_emb.len(),
        blur_video_max * 100.0
    ));
}

fn check_task(run: &str, got: &tasks::TaskRow, want: &Value, total: i64, r: &mut Report) {
    let w = (
        want["status"].as_str().unwrap(),
        want["processed"].as_i64().unwrap(),
    );
    if (got.status.as_str(), got.processed) != w || got.total != total {
        r.fail(format!(
            "{run}: task {}/{}/{} vs {w:?} total {total}",
            got.status, got.processed, got.total
        ));
    }
}

#[test]
#[ignore = "runs the processing pipeline on the fixture library; run with --ignored"]
fn processing_matches_python() {
    let Some(root) = fixtures_dir() else { return };
    let out = root.join("out/processing");
    let Ok(meta) = std::fs::read_to_string(out.join("processing.json")) else {
        eprintln!("SKIP: out/processing missing (dump_processing_fixtures.py)");
        return;
    };
    let data_dir = tempfile::tempdir().unwrap();
    let fx = Fixture {
        meta: serde_json::from_str(&meta).unwrap(),
        exif: serde_json::from_str(
            &std::fs::read_to_string(root.join("out/exif/exif.json")).unwrap(),
        )
        .unwrap(),
        config: std::fs::read_to_string(out.join("config.yaml")).unwrap(),
        ffmpeg: ensure_ffmpeg_available(None, data_dir.path()).expect("ffmpeg"),
        out,
    };
    let mut report = Report::default();
    let runs = fx.meta["runs"].clone();
    let registry = Registry::new();

    // process_media with exif, blur and embeddings
    let run = "core";
    let spec = &runs[run];
    let r = prepare(&fx, "scanned.db", &spec["overrides"]);
    let task = r.new_task("process_media");
    let started = std::time::Instant::now();
    {
        let (ctx, registry_ref, task) = (&r.ctx, &registry, task.clone());
        let mut s = r.session();
        std::thread::scope(|scope| {
            scope.spawn(|| run_media_processing(&mut s, ctx, registry_ref, &task));
        });
    }
    let secs = started.elapsed().as_secs_f64();
    let got = snapshot(&r.rt, &r.pool);
    let want = python_snapshot(&fx, "core.db");
    compare(&fx, run, &got, &want, true, &mut report);
    check_task(
        run,
        &r.task(&task),
        &spec["task"],
        spec["task"]["total"].as_i64().unwrap(),
        &mut report,
    );
    report.notes.push(format!(
        "{run}: Rust {secs:.1} s, Python {} s",
        spec["seconds"]
    ));

    // run_processor/exif with force, on Python's core result
    let run = "single_exif_force";
    let spec = &runs[run];
    let r = prepare(&fx, "core.db", &spec["overrides"]);
    let task = r.new_task("run_processor");
    {
        let mut s = r.session();
        let (ctx, task) = (&r.ctx, task.clone());
        std::thread::scope(|scope| {
            scope.spawn(|| {
                run_single_processor(&mut s, ctx, &registry, &task, "exif", true).unwrap()
            });
        });
    }
    let got = snapshot(&r.rt, &r.pool);
    let want = python_snapshot(&fx, "single_exif_force.db");
    compare(&fx, run, &got, &want, true, &mut report);
    let processed = spec["task"]["processed"].as_i64().unwrap();
    check_task(run, &r.task(&task), &spec["task"], processed, &mut report);

    // run_processors_for_media(blur, embedding_extractor) on 5 ids
    let run = "for_media";
    let spec = &runs[run];
    let r = prepare(&fx, "core.db", &spec["overrides"]);
    let task = r.new_task("run_processor_for_media");
    let ids: Vec<i64> = spec["media_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_i64().unwrap())
        .collect();
    let names: Vec<String> = spec["processors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect();
    {
        let mut s = r.session();
        let (ctx, task) = (&r.ctx, task.clone());
        std::thread::scope(|scope| {
            scope.spawn(|| {
                run_processors_for_media(&mut s, ctx, &registry, &task, &names, &ids).unwrap()
            });
        });
    }
    let got = snapshot(&r.rt, &r.pool);
    let want = python_snapshot(&fx, "for_media.db");
    compare(&fx, run, &got, &want, false, &mut report);
    check_task(
        run,
        &r.task(&task),
        &spec["task"],
        spec["task"]["total"].as_i64().unwrap(),
        &mut report,
    );

    for n in &report.notes {
        println!("{n}");
    }
    println!("{} differences", report.failures.len());
    for f in &report.failures {
        println!("  {f}");
    }
    assert!(report.failures.is_empty());
}
