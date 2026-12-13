//! L4: RAW previews decoded for thumbnails and scenes against the full
//! preview decode. Reads every RAW file under the `OMOIDE_PREVIEW_CORPUS`
//! paths (read-only, `;`/`:`-separated like `PATH`). TIFF-based RAW with an
//! embedded JPEG (ARW, CR2, DNG, NEF, …) decodes it with DCT scaling; other
//! RAW (CR3, RAF, …) uses rawler's already decoded preview. Fails if a
//! thumbnail or scene differs in size, a thumbnail by an average channel
//! error of 4 or more, if pHash changes, if the blur score (now on the
//! scaled gray plane) moves by more than 10 %, or (with `OMOIDE_PREVIEW_CLIP` set
//! to a CLIP model folder) if a scene's embedding drops below cosine 0.995.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use omoide_media::decode::{exif_transpose, open_image, pillow_convert_rgb};
use omoide_media::frames::{fit_processing_size, load_photo_scene};
use omoide_media::thumbnails::{
    prepare_photo_thumbnail, prepare_photo_thumbnail_from, thumbnail_size,
};
use omoide_ml::blur::laplacian_score;
use omoide_ml::clip::ClipEncoder;
use omoide_ml::cv::Mat;
use omoide_ml::phash::{phash_image, pillow_convert_l};

const RAW: [&str; 11] = [
    "arw", "cr2", "cr3", "dng", "nef", "nrw", "orf", "pef", "raf", "rw2", "srw",
];

fn raws(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            raws(&path, out);
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| RAW.contains(&e.to_ascii_lowercase().as_str()))
        {
            out.push(path);
        }
    }
}

fn mean_error(a: &[u8], b: &[u8]) -> f64 {
    a.iter()
        .zip(b)
        .map(|(x, y)| f64::from(x.abs_diff(*y)))
        .sum::<f64>()
        / a.len() as f64
}

#[test]
#[ignore = "set OMOIDE_PREVIEW_CORPUS to RAW files or folders (read-only)"]
fn camera_preview_quality() {
    let mut paths = Vec::new();
    for entry in std::env::split_paths(&std::env::var_os("OMOIDE_PREVIEW_CORPUS").unwrap()) {
        if entry.is_file() {
            paths.push(entry);
        } else {
            raws(&entry, &mut paths);
        }
    }
    paths.sort();
    assert!(!paths.is_empty());
    let clip = std::env::var_os("OMOIDE_PREVIEW_CLIP")
        .map(|model| ClipEncoder::new(Path::new(&model), false).unwrap());
    let (mut full_total, mut scaled_total) = (Duration::ZERO, Duration::ZERO);
    let (mut checked, mut scaled_files) = (0, 0);
    let (mut worst_thumb, mut worst_scene, mut worst_cosine) = (0.0f64, 0.0f64, 1.0f32);
    let mut worst_blur = 1.0f32;
    for path in &paths {
        let name = path.file_name().unwrap().to_string_lossy();
        let opened = match open_image(path) {
            Ok(opened) => opened,
            Err(e) => {
                eprintln!("skip {name}: {e}");
                continue;
            }
        };
        // The thumbnail's decode scale: twice its size, in source orientation.
        let (w, h) = opened.size();
        let scale = if matches!(opened.orientation(), 5..=8) {
            thumbnail_size(h, w).map(|(tw, th)| (th, tw))
        } else {
            thumbnail_size(w, h)
        }
        .map_or(1, |(tw, th)| opened.preview_scale((tw * 2, th * 2)));
        // Best of two alternating runs, so caching favours neither path.
        let (mut full_time, mut scaled_time) = (Duration::MAX, Duration::MAX);
        let (mut baseline, mut thumbnail, mut full) = (None, None, None);
        for _ in 0..2 {
            let started = Instant::now();
            let decoded = opened.decode().unwrap();
            baseline =
                Some(prepare_photo_thumbnail_from(&opened, Some(decoded.clone()), true).unwrap());
            full_time = full_time.min(started.elapsed());
            full = Some(decoded);
            let started = Instant::now();
            thumbnail = Some(prepare_photo_thumbnail(&opened, true).unwrap());
            scaled_time = scaled_time.min(started.elapsed());
        }
        let (baseline, thumbnail, full) = (baseline.unwrap(), thumbnail.unwrap(), full.unwrap());
        assert_eq!(baseline.image.dimensions(), thumbnail.image.dimensions());
        let thumb_error = mean_error(baseline.image.as_raw(), thumbnail.image.as_raw());
        assert!(thumb_error < 4.0, "{name}: thumbnail error {thumb_error}");

        let original_hash = phash_image(&full);
        let oriented = pillow_convert_rgb(&exif_transpose(full, opened.orientation()));
        // Python's blur input for a RAW preview: the full-size gray plane.
        let full_gray = pillow_convert_l(&image::DynamicImage::ImageRgb8(oriented.clone()));
        let before = fit_processing_size(oriented);
        let scene = load_photo_scene(path).unwrap();
        assert_eq!(before.dimensions(), scene.rgb.dimensions(), "{name}");
        assert_eq!(
            original_hash,
            phash_image(&scene.image.decode().unwrap()),
            "{name}: pHash"
        );
        let scene_error = mean_error(before.as_raw(), scene.rgb.as_raw());
        let blur = |g: &image::GrayImage| {
            laplacian_score(&Mat::new(
                g.width() as usize,
                g.height() as usize,
                1,
                g.as_raw().clone(),
            ))
        };
        let blur_ratio = blur(&scene.gray) / blur(&full_gray).max(f32::EPSILON);
        assert!(
            (0.9..=1.1).contains(&blur_ratio),
            "{name}: blur score ratio {blur_ratio}"
        );
        let cosine = clip.as_ref().map(|clip| {
            let vectors = clip.encode_images(&[before, scene.rgb]).unwrap();
            let cosine = vectors.row(0).dot(&vectors.row(1));
            assert!(cosine >= 0.995, "{name}: CLIP cosine {cosine}");
            cosine
        });
        checked += 1;
        if scale > 1 {
            scaled_files += 1;
        }
        full_total += full_time;
        scaled_total += scaled_time;
        worst_thumb = worst_thumb.max(thumb_error);
        worst_scene = worst_scene.max(scene_error);
        if (blur_ratio - 1.0).abs() > (worst_blur - 1.0).abs() {
            worst_blur = blur_ratio;
        }
        if let Some(c) = cosine {
            worst_cosine = worst_cosine.min(c);
        }
        eprintln!(
            "{name} {:?} {:?} orientation={} scale=1/{scale}: thumbnail full {full_time:?} scaled {scaled_time:?}, thumbnail MAE {thumb_error:.3}, scene MAE {scene_error:.3}, blur ratio {blur_ratio:.3}, CLIP {cosine:?}",
            opened.container(),
            opened.size(),
            opened.orientation(),
        );
    }
    eprintln!(
        "RAW_PREVIEW {checked} files ({scaled_files} scaled): thumbnails full {full_total:?}, scaled {scaled_total:?} ({:.2}x); worst thumbnail MAE {worst_thumb:.3}, scene MAE {worst_scene:.3}, blur ratio {worst_blur:.3}, CLIP cosine {}",
        full_total.as_secs_f64() / scaled_total.as_secs_f64().max(f64::EPSILON),
        if clip.is_some() {
            format!("{worst_cosine:.5}")
        } else {
            "not measured".into()
        }
    );
    assert!(checked > 0);
}
