//! Stage timings on copied beta photos; never run on a personal media directory.
use std::{hint::black_box, path::Path, time::Instant};

use omoide_media::{
    decode::{exif_transpose, open_image, pillow_convert_rgb},
    frames::{fit_processing_size, load_photo_scene, processing_size},
    thumbnails::prepare_photo_thumbnail_from,
};
use omoide_ml::phash::{phash_image, pillow_convert_l};

#[test]
#[ignore = "requires OMOIDE_BETA_MEDIA pointing inside workspace out/"]
fn profile_copied_photos() {
    let root =
        std::path::PathBuf::from(std::env::var_os("OMOIDE_BETA_MEDIA").expect("OMOIDE_BETA_MEDIA"))
            .canonicalize()
            .unwrap();
    let workspace_out = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../out")
        .canonicalize()
        .unwrap();
    assert!(
        root.starts_with(workspace_out),
        "use only disposable media under workspace out/"
    );
    let mut paths: Vec<_> = std::fs::read_dir(&root)
        .unwrap()
        .map(|p| p.unwrap().path())
        .filter(|p| p.is_file())
        .collect();
    paths.sort();
    let mut times = std::collections::BTreeMap::<&str, f64>::new();
    let mut timed =
        |name, start: Instant| *times.entry(name).or_default() += start.elapsed().as_secs_f64();
    for path in &paths {
        assert!(path.canonicalize().unwrap().starts_with(&root));
        let start = Instant::now();
        let opened = open_image(path).unwrap();
        let (w, h) = opened.size();
        let orientation = opened.orientation();
        let swaps = matches!(orientation, 5..=8);
        let (tw, th) = if swaps {
            processing_size(h, w)
        } else {
            processing_size(w, h)
        };
        timed("open", start);
        let start = Instant::now();
        let decoded = opened
            .decode_draft((
                w.div_ceil(2).max(if swaps { th } else { tw }),
                h.div_ceil(2).max(if swaps { tw } else { th }),
            ))
            .unwrap();
        timed("decode", start);
        let start = Instant::now();
        let decoded = exif_transpose(decoded, orientation);
        let decoded = pillow_convert_rgb(&decoded);
        timed("orient_rgb", start);
        let start = Instant::now();
        let gray = pillow_convert_l(&image::DynamicImage::ImageRgb8(decoded.clone()));
        timed("gray", start);
        let start = Instant::now();
        let rgb = fit_processing_size(decoded);
        timed("area", start);
        black_box((&gray, &rgb));
        let start = Instant::now();
        black_box(load_photo_scene(path).unwrap());
        timed("whole_frame", start);
        let start = Instant::now();
        let full = opened.decode().unwrap();
        timed("full_decode", start);
        let start = Instant::now();
        black_box(phash_image(&full));
        timed("phash", start);
        let start = Instant::now();
        black_box(prepare_photo_thumbnail_from(&opened, Some(full), true).unwrap());
        timed("thumbnail", start);
    }
    println!(
        "BETA_PROFILE {}",
        serde_json::json!({"count":paths.len(), "seconds":times})
    );
}
