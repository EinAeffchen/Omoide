//! P3-3: media thumbnails against Python (`out/thumbnails/` from
//! `dump_thumbnail_fixtures.py`) on every manifest item.
//!
//! - `scan`: `process_file`'s prepared thumbnail saved by
//!   `save_thumbnail_image` → `prepare_photo_thumbnail_from` with the full
//!   decode the scan already made for the pHash + `save_thumbnail_image`.
//! - `generate`: `generate_thumbnail` (photos re-decoded, videos via
//!   ffmpeg). JPEGs at least twice the thumbnail size decode with DCT
//!   scaling there (F90, L3; RAW embedded previews too, L4), so Python's
//!   full decode is not reproduced: those may differ up to a mean of
//!   [`SCALED_MEAN_LIMIT`] per channel.
//!
//! Where the port fixes a Python bug (F90, no upscaling) the reference is
//! Python with the same fix (`fixed`). Target: byte-identical JPEGs and the
//! same relative paths (C8); differences are reported as pixel diffs.
//!
//! `cargo test -p parity --release --test thumbnails -- --ignored --nocapture`.

use std::path::{Path, PathBuf};

struct Item<'a> {
    id: &'a str,
    path: &'a Path,
    kind: MediaKind,
}

use image::RgbImage;
use omoide_media::decode::{decode_jpeg_color, open_image};
use omoide_media::ffmpeg::ensure_ffmpeg_available;
use omoide_media::thumbnails::{
    generate_thumbnail, prepare_photo_thumbnail_from, save_thumbnail_image, thumbnail_size,
};
use parity::{MediaKind, fixtures_dir, load_manifest};
use serde_json::Value;

/// Mean per-channel difference allowed for a regenerated thumbnail whose
/// JPEG source decodes with DCT scaling. Before encoding the scaled
/// thumbnails stay below 4 against the full decode (`omoide-media`'s
/// `jpeg_preview` benchmark); here both sides are decoded thumbnail JPEGs,
/// whose quantization adds to that.
const SCALED_MEAN_LIMIT: f64 = 6.0;

/// Whether `generate_thumbnail` decodes this photo with DCT scaling: the
/// preview scale for twice the thumbnail size, in source orientation. This
/// covers RAW embedded JPEG previews too (L4).
fn scaled_decode(path: &Path, auto_rotate: bool) -> bool {
    let Ok(opened) = open_image(path) else {
        return false;
    };
    let (w, h) = opened.size();
    let orientation = if auto_rotate { opened.orientation() } else { 1 };
    let target = if matches!(orientation, 5..=8) {
        thumbnail_size(h, w).map(|(tw, th)| (th, tw))
    } else {
        thumbnail_size(w, h)
    };
    target.is_some_and(|(tw, th)| opened.preview_scale((tw * 2, th * 2)) > 1)
}

fn diff(a: &RgbImage, b: &RgbImage) -> (f64, u8) {
    let mut sum = 0u64;
    let mut max = 0u8;
    for (x, y) in a.as_raw().iter().zip(b.as_raw()) {
        let d = x.abs_diff(*y);
        sum += u64::from(d);
        max = max.max(d);
    }
    (sum as f64 / a.as_raw().len() as f64, max)
}

/// Compares a written thumbnail with Python's: `Ok(true)` when identical,
/// `Ok(false)` when within `mean_limit`, otherwise the difference.
fn compare(got_path: &Path, want_path: &Path, mean_limit: Option<f64>) -> Result<bool, String> {
    let got = std::fs::read(got_path).unwrap();
    let want = std::fs::read(want_path).unwrap();
    if got == want {
        return Ok(true);
    }
    let (Some(g), Some(w)) = (decode_jpeg_color(&got), decode_jpeg_color(&want)) else {
        return Err("undecodable".into());
    };
    if g.dimensions() != w.dimensions() {
        return Err(format!("size {:?} vs {:?}", g.dimensions(), w.dimensions()));
    }
    let (mean, max) = diff(&g, &w);
    if mean_limit.is_some_and(|limit| mean <= limit) {
        return Ok(false);
    }
    Err(format!(
        "bytes differ ({} vs {}), pixels mean {mean:.3} max {max}",
        got.len(),
        want.len()
    ))
}

#[test]
#[ignore = "thumbnails every fixture item; run with --ignored"]
fn thumbnails_match_python() {
    let Some(root) = fixtures_dir() else { return };
    let out = root.join("out/thumbnails");
    let Ok(text) = std::fs::read_to_string(out.join("thumbnails.json")) else {
        eprintln!("SKIP: out/thumbnails/thumbnails.json missing");
        return;
    };
    let want: Value = serde_json::from_str(&text).unwrap();
    let auto_rotate = want["settings"]["auto_rotate"].as_bool().unwrap();
    let folder_size = want["settings"]["thumb_dir_folder_size"].as_u64().unwrap();
    let data_dir = tempfile::tempdir().unwrap();
    let ffmpeg = ensure_ffmpeg_available(None, data_dir.path()).expect("ffmpeg");
    let thumb_dir = tempfile::tempdir().unwrap();
    let thumb_dir = thumb_dir.path();
    // Python decides by suffix (`scan.VIDEO_SUFFIXES`, which has `.gif`),
    // not by the manifest kind.
    let video_suffixes = omoide_config::ScanSettings::default().video_suffixes;
    let is_video = |path: &Path| {
        let ext = path
            .extension()
            .map(|e| format!(".{}", e.to_string_lossy().to_lowercase()))
            .unwrap_or_default();
        video_suffixes.contains(&ext)
    };

    let mut failures = Vec::new();
    let (mut compared, mut identical, mut scaled) = (0, 0, 0);
    let mut check = |failures: &mut Vec<String>,
                     tag: String,
                     rel: &str,
                     row: &Value,
                     want_file: &Path,
                     mean_limit: Option<f64>| {
        compared += 1;
        if Some(rel) != row["path"].as_str() {
            failures.push(format!("{tag}: path {rel} vs {}", row["path"]));
        }
        match compare(&thumb_dir.join(rel), want_file, mean_limit) {
            Ok(true) => identical += 1,
            Ok(false) => scaled += 1,
            Err(why) => failures.push(format!("{tag}: {why}")),
        }
    };
    // Manifest items, then the generator's `extras`, numbered like Python.
    let mut items: Vec<(String, PathBuf, MediaKind)> = load_manifest(&root)
        .unwrap()
        .into_iter()
        .map(|i| (i.id, i.path, i.kind))
        .collect();
    for e in want["extras"].as_array().unwrap() {
        items.push((
            e["id"].as_str().unwrap().to_owned(),
            PathBuf::from(e["path"].as_str().unwrap()),
            MediaKind::Image,
        ));
    }
    for (n, (id, path, kind)) in items.iter().enumerate() {
        let n = n as i64 + 1;
        let item = Item {
            id,
            path,
            kind: *kind,
        };
        let row = &want["items"][item.id];
        let fixed = row.get("fixed");
        let pick = |key: &str| fixed.map_or(&row[key], |f| &f[key]);
        let file = |kind: &str| {
            let suffix = if fixed.is_some() { "_fixed" } else { "" };
            out.join(format!("{}_{kind}{suffix}.jpg", item.id))
        };
        if item.kind == MediaKind::Image && !is_video(item.path) {
            let scan = pick("scan");
            if scan["path"].is_string() {
                // The scan reuses its pHash decode (`scan.rs`).
                let thumb = open_image(item.path)
                    .and_then(|o| {
                        let decoded = o.decode().ok();
                        prepare_photo_thumbnail_from(&o, decoded, auto_rotate)
                    })
                    .unwrap_or_else(|e| panic!("{}: {e}", item.id));
                let rel = save_thumbnail_image(thumb_dir, folder_size, n, &thumb).unwrap();
                check(
                    &mut failures,
                    format!("{} scan", item.id),
                    &rel,
                    scan,
                    &file("scan"),
                    None,
                );
            } else {
                println!(
                    "{}: Python prepared no scan thumbnail ({})",
                    item.id, scan["error"]
                );
            }
        }
        let generate = pick("generate");
        let got = generate_thumbnail(
            &ffmpeg,
            thumb_dir,
            folder_size,
            n,
            item.path,
            is_video(item.path),
            auto_rotate,
        );
        let mean_limit = (!is_video(item.path) && scaled_decode(item.path, auto_rotate))
            .then_some(SCALED_MEAN_LIMIT);
        match (got, generate["path"].as_str()) {
            (Ok(rel), Some(_)) => check(
                &mut failures,
                format!("{} generate", item.id),
                &rel,
                generate,
                &file("gen"),
                mean_limit,
            ),
            (Err(e), None) => println!("{}: both failed ({e} / {})", item.id, generate["error"]),
            (got, _) => failures.push(format!("{}: generate {got:?} vs {}", item.id, generate)),
        }
    }
    drop(check);
    println!(
        "{identical}/{compared} thumbnails byte-identical, {scaled} DCT-scaled within mean {SCALED_MEAN_LIMIT}"
    );
    for f in &failures {
        println!("  {f}");
    }
    assert!(failures.is_empty(), "{} differences", failures.len());
}
