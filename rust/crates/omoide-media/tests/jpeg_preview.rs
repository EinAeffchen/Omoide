//! L3: thumbnails from a DCT-scaled JPEG decode against the full decode.
//! Reads every JPEG under the `OMOIDE_JPEG_CORPUS` directories (read-only,
//! `;`/`:`-separated like `PATH`), prints per-file timings and error, and
//! fails if a scaled thumbnail differs in size or by an average channel
//! error of 4 or more. pHash is unaffected: it always hashes the full decode,
//! which the scan reuses for the thumbnail.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use omoide_media::decode::open_image;
use omoide_media::thumbnails::{prepare_photo_thumbnail, prepare_photo_thumbnail_from};

fn jpegs(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            jpegs(&path, out);
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("jpg") || e.eq_ignore_ascii_case("jpeg"))
        {
            out.push(path);
        }
    }
}

#[test]
#[ignore = "set OMOIDE_JPEG_CORPUS to directories of JPEGs (read-only)"]
fn scaled_jpeg_thumbnails_match_full_decode() {
    let mut paths = Vec::new();
    for entry in std::env::split_paths(&std::env::var_os("OMOIDE_JPEG_CORPUS").unwrap()) {
        if entry.is_file() {
            paths.push(entry);
        } else {
            jpegs(&entry, &mut paths);
        }
    }
    paths.sort();
    assert!(!paths.is_empty());
    let (mut full_total, mut scaled_total) = (Duration::ZERO, Duration::ZERO);
    let mut worst = (0.0f64, PathBuf::new());
    let mut checked = 0;
    for path in &paths {
        let Ok(opened) = open_image(path) else {
            eprintln!("skip {}: not decodable", path.display());
            continue;
        };
        // Best of two, alternating, so neither side profits from warm-up.
        let (mut full_time, mut scaled_time) = (Duration::MAX, Duration::MAX);
        let (mut baseline, mut scaled) = (None, None);
        for _ in 0..2 {
            let started = Instant::now();
            let full = opened.decode().unwrap();
            baseline = Some(prepare_photo_thumbnail_from(&opened, Some(full), true).unwrap());
            full_time = full_time.min(started.elapsed());
            let started = Instant::now();
            scaled = Some(prepare_photo_thumbnail(&opened, true).unwrap());
            scaled_time = scaled_time.min(started.elapsed());
        }
        let (baseline, scaled) = (baseline.unwrap(), scaled.unwrap());
        assert_eq!(
            baseline.image.dimensions(),
            scaled.image.dimensions(),
            "{}",
            path.display()
        );
        let error = baseline
            .image
            .as_raw()
            .iter()
            .zip(scaled.image.as_raw())
            .map(|(a, b)| f64::from(a.abs_diff(*b)))
            .sum::<f64>()
            / scaled.image.as_raw().len().max(1) as f64;
        if error > worst.0 {
            worst = (error, path.clone());
        }
        full_total += full_time;
        scaled_total += scaled_time;
        checked += 1;
        eprintln!(
            "{} {:?} orientation={} -> {:?}: full {full_time:?}, scaled {scaled_time:?}, MAE {error:.3}",
            path.file_name().unwrap().to_string_lossy(),
            opened.size(),
            opened.orientation(),
            scaled.image.dimensions(),
        );
        assert!(
            error < 4.0,
            "{}: average channel error {error}",
            path.display()
        );
    }
    eprintln!(
        "JPEG_PREVIEW {checked} files: full {full_total:?}, scaled {scaled_total:?} ({:.1}x), worst MAE {:.3} ({})",
        full_total.as_secs_f64() / scaled_total.as_secs_f64().max(1e-9),
        worst.0,
        worst.1.display()
    );
}
