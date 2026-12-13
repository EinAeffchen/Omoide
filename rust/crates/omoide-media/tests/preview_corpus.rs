//! Optional checks against the camera fixtures listed in the Rust port notes.

use std::path::{Path, PathBuf};
use std::time::Instant;

use omoide_media::decode::{exif_transpose, open_image, pillow_convert_rgb};
use omoide_media::frames::{fit_processing_size, load_photo_scene};
use omoide_media::thumbnails::{prepare_photo_thumbnail, prepare_photo_thumbnail_from};
use omoide_ml::clip::ClipEncoder;
use omoide_ml::phash::phash_image;

#[test]
#[ignore = "set OMOIDE_PREVIEW_CORPUS to the downloaded camera fixtures"]
fn camera_preview_quality() {
    let corpus = PathBuf::from(std::env::var_os("OMOIDE_PREVIEW_CORPUS").unwrap());
    let clip = std::env::var_os("OMOIDE_PREVIEW_CLIP")
        .map(|model| ClipEncoder::new(Path::new(&model), false).unwrap());
    for name in [
        "camera.cr3",
        "camera.nef",
        "camera.raf",
        "camera.orf",
        "camera.rw2",
    ] {
        let path = corpus.join(name);
        let opened = open_image(&path).unwrap();
        let started = Instant::now();
        let full = opened.decode().unwrap();
        let baseline = prepare_photo_thumbnail_from(&opened, Some(full.clone()), true).unwrap();
        let baseline_time = started.elapsed();
        let started = Instant::now();
        let thumbnail = prepare_photo_thumbnail(&opened, true).unwrap();
        let preview_time = started.elapsed();
        assert_eq!(baseline.image.dimensions(), thumbnail.image.dimensions());
        let pixel_error = baseline
            .image
            .as_raw()
            .iter()
            .zip(thumbnail.image.as_raw())
            .map(|(a, b)| f64::from(a.abs_diff(*b)))
            .sum::<f64>()
            / thumbnail.image.as_raw().len() as f64;
        assert!(
            pixel_error < 4.0,
            "{name}: average channel error {pixel_error}"
        );

        let original_hash = phash_image(&full);
        let before = fit_processing_size(pillow_convert_rgb(&exif_transpose(
            full,
            opened.orientation(),
        )));
        let scene = load_photo_scene(&path).unwrap();
        assert_eq!(before.dimensions(), scene.rgb.dimensions());
        assert_eq!(original_hash, phash_image(&scene.image.decode().unwrap()));
        let metadata = omoide_media::exif::read_image_exif_file(&path).is_some();
        let similarity = clip.as_ref().map(|clip| {
            let vectors = clip.encode_images(&[before, scene.rgb]).unwrap();
            let cosine = vectors.row(0).dot(&vectors.row(1));
            assert!(cosine >= 0.995, "{name}: CLIP cosine {cosine}");
            cosine
        });
        eprintln!(
            "{name} {:?} {:?} orientation={} EXIF={metadata}, thumbnail full={baseline_time:?} scaled={preview_time:?}, MAE={pixel_error:.3}, CLIP={similarity:?}",
            opened.container(),
            opened.size(),
            opened.orientation()
        );
    }
}
