//! P3-2: photo frames decoded by Rust (`omoide_media::frames::load_photo_scene`:
//! open, orientation, JPEG draft scale, `exif_transpose`, `convert("RGB")`,
//! INTER_AREA) against Python's `load_photo_scene` output
//! (`out/frames/<id>.png` + `frames.json`, from `dump_parity_fixtures.py`).
//!
//! §5.2 target: mean abs diff ≤ 0.5 and max ≤ 8 per frame; the actual
//! numbers are printed. A RAW embedded JPEG decodes with DCT scaling where
//! Python had already loaded it at full size (F102, L4), so those frames
//! allow a max of [`RAW_PREVIEW_MAX`] at the same mean and a gray plane
//! (the blur input) at half size. `source_size` in `frames.json` is the size after
//! `draft()`, i.e. the decode size. HEIF needs libheif: set `OMOIDE_LIBHEIF_PATH`, e.g.
//! to pillow-heif's own `.venv/Lib/site-packages/pillow_heif.libs/libheif-*.dll`;
//! without it HEIF items are skipped.
//!
//! `cargo test -p parity --release --test decode -- --ignored --nocapture`.

use std::collections::BTreeMap;

use omoide_media::decode::{Container, open_image};
use omoide_media::frames::load_photo_scene;
use parity::{MediaKind, fixtures_dir, load_manifest};
use serde::Deserialize;

/// Max per-channel difference for a scaled RAW embedded JPEG preview.
const RAW_PREVIEW_MAX: u8 = 24;

#[derive(Deserialize)]
struct FrameMeta {
    rgb_shape: [u32; 3],
    gray_shape: [u32; 2],
    source_size: [u32; 2],
    orientation: u32,
}

#[test]
#[ignore = "reads the fixture media; run with --ignored"]
fn photo_frames_match_python() {
    let Some(root) = fixtures_dir() else { return };
    let meta: BTreeMap<String, FrameMeta> = serde_json::from_str(
        &std::fs::read_to_string(root.join("out/frames/frames.json")).unwrap(),
    )
    .unwrap();
    let heif_available = std::env::var_os("OMOIDE_LIBHEIF_PATH").is_some();
    let mut failures = Vec::new();
    let mut skipped = Vec::new();
    let (mut exact, mut checked, mut worst_mean, mut worst_max) = (0, 0, 0.0f64, 0u8);
    let mut gray_checked = 0;
    for item in load_manifest(&root).unwrap() {
        if item.kind != MediaKind::Image {
            continue;
        }
        let Some(want) = meta.get(&item.id) else {
            continue;
        };
        let ext = item
            .path
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if matches!(ext.as_str(), "heic" | "heif") && !heif_available {
            skipped.push(item.id.clone());
            continue;
        }
        let opened = open_image(&item.path).unwrap_or_else(|e| panic!("{}: {e}", item.id));
        let tag = format!("{} ({ext})", item.id);
        // A RAW file opened as its embedded JPEG.
        let raw_preview =
            opened.container() == Container::Jpeg && !matches!(ext.as_str(), "jpg" | "jpeg");
        // Python records `image.size` after draft(): the decode size.
        let (w0, h0) = opened.size();
        let decoded = [1, 2, 4, 8]
            .into_iter()
            .map(|sc: u32| [w0.div_ceil(sc), h0.div_ceil(sc)])
            .find(|s| *s == want.source_size);
        if decoded.is_none() {
            failures.push(format!(
                "{tag}: size {:?} vs {:?}",
                opened.size(),
                want.source_size
            ));
        }
        if opened.orientation() != want.orientation {
            failures.push(format!(
                "{tag}: orientation {} vs {}",
                opened.orientation(),
                want.orientation
            ));
        }
        let scene = load_photo_scene(&item.path).unwrap_or_else(|e| panic!("{}: {e}", item.id));
        let [h, w, _] = want.rgb_shape;
        let [gh, gw] = want.gray_shape;
        let stored = if matches!(want.orientation, 5..=8) {
            (gh, gw)
        } else {
            (gw, gh)
        };
        if stored != (want.source_size[0], want.source_size[1]) {
            failures.push(format!("{tag}: gray {gw}x{gh} is not the decode size"));
        }
        // Python loaded RAW previews at full size; Rust may decode at half.
        let half = (gw.div_ceil(2), gh.div_ceil(2));
        if scene.gray.dimensions() != (gw, gh) && !(raw_preview && scene.gray.dimensions() == half)
        {
            failures.push(format!(
                "{tag}: gray {:?} vs {gw}x{gh}",
                scene.gray.dimensions()
            ));
        }
        // PhotoScene.gray, where the blur section saved it.
        let npy = root.join(format!("out/blur/gray/{}.npy", item.id));
        if npy.is_file() {
            let want_gray: ndarray::Array2<u8> = ndarray_npy::read_npy(npy).unwrap();
            gray_checked += 1;
            if want_gray.as_slice().unwrap() != scene.gray.as_raw().as_slice() {
                failures.push(format!("{tag}: gray plane differs"));
            }
        }
        let reference = image::open(root.join(format!("out/frames/{}.png", item.id)))
            .unwrap()
            .to_rgb8();
        assert_eq!(reference.dimensions(), (w, h), "{tag}: reference shape");
        if scene.rgb.dimensions() != (w, h) {
            failures.push(format!(
                "{tag}: rgb {:?} vs {w}x{h}",
                scene.rgb.dimensions()
            ));
            continue;
        }
        let (sum, max) = scene.rgb.as_raw().iter().zip(reference.as_raw()).fold(
            (0u64, 0u8),
            |(s, m), (a, b)| {
                let d = a.abs_diff(*b);
                (s + u64::from(d), m.max(d))
            },
        );
        let mean = sum as f64 / scene.rgb.as_raw().len() as f64;
        checked += 1;
        if max == 0 {
            exact += 1;
        } else {
            eprintln!("{tag}: mean {mean:.4}, max {max}");
        }
        worst_mean = worst_mean.max(mean);
        worst_max = worst_max.max(max);
        let max_limit = if raw_preview { RAW_PREVIEW_MAX } else { 8 };
        if mean > 0.5 || max > max_limit {
            failures.push(format!("{tag}: mean {mean:.4}, max {max}"));
        }
    }
    eprintln!(
        "{checked} frames, {exact} bit-identical; worst mean {worst_mean:.4}, worst max {worst_max}; {gray_checked} gray planes; skipped {skipped:?}"
    );
    assert!(failures.is_empty(), "{failures:#?}");
}
