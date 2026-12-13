//! Photo frames for the processors: a port of `app/frames.py`
//! (`processing_size`, `load_photo_scene`). Video frames: [`crate::video`].

use std::path::Path;

use image::{GrayImage, RgbImage};
use omoide_ml::cv::{Mat, resize_area};
use omoide_ml::phash::pillow_convert_l;

use crate::decode::{DecodeError, OpenedImage, exif_transpose, open_image, pillow_convert_rgb};

/// `PROCESSING_MAX_DIM`: longest side of the frames handed to the
/// processors (face boxes are stored in these coordinates).
pub const PROCESSING_MAX_DIM: u32 = 1280;

/// `processing_size(width, height)`: longest side capped at 1280, scaled
/// with `int(side * (1280 / longest))`.
pub fn processing_size(width: u32, height: u32) -> (u32, u32) {
    let longest = width.max(height);
    if longest <= PROCESSING_MAX_DIM {
        return (width, height);
    }
    let scale = f64::from(PROCESSING_MAX_DIM) / f64::from(longest);
    (
        (f64::from(width) * scale) as u32,
        (f64::from(height) * scale) as u32,
    )
}

/// `fit_processing_size(rgb)`: INTER_AREA down to [`processing_size`].
pub fn fit_processing_size(rgb: RgbImage) -> RgbImage {
    let (w, h) = rgb.dimensions();
    let (tw, th) = processing_size(w, h);
    if (tw, th) == (w, h) {
        return rgb;
    }
    resize_rgb_area(&rgb, tw, th)
}

fn resize_rgb_area(rgb: &RgbImage, w: u32, h: u32) -> RgbImage {
    let out = resize_area(&Mat::from_rgb(rgb), w as usize, h as usize);
    RgbImage::from_raw(w, h, out.data).expect("resize output size")
}

/// `PhotoScene`: a photo prepared once for all processors.
#[derive(Debug)]
pub struct PhotoScene {
    /// The opened file (EXIF and the like).
    pub image: OpenedImage,
    /// EXIF-oriented RGB, at most [`PROCESSING_MAX_DIM`] (INTER_AREA).
    pub rgb: RgbImage,
    /// EXIF-oriented luma at decode resolution (≥ half the original), for
    /// the blur score.
    pub gray: GrayImage,
}

/// `load_photo_scene(path)`: decode once, oriented, at processing size.
/// JPEGs larger than twice the processing size decode at half DCT scale.
pub fn load_photo_scene(path: &Path) -> Result<PhotoScene, DecodeError> {
    let image = open_image(path)?;
    let (width, height) = image.size();
    let orientation = image.orientation();
    let swaps_axes = matches!(orientation, 5..=8);
    let (target_w, target_h) = if swaps_axes {
        processing_size(height, width)
    } else {
        processing_size(width, height)
    };
    // draft() works in stored (unrotated) orientation.
    let draft = (
        width
            .div_ceil(2)
            .max(if swaps_axes { target_h } else { target_w }),
        height
            .div_ceil(2)
            .max(if swaps_axes { target_w } else { target_h }),
    );
    let decoded = exif_transpose(image.decode_preview(draft)?, orientation);
    let decoded = pillow_convert_rgb(&decoded);
    let gray = pillow_convert_l(&image::DynamicImage::ImageRgb8(decoded.clone()));
    let rgb = if decoded.dimensions() != (target_w, target_h) {
        resize_rgb_area(&decoded, target_w, target_h)
    } else {
        decoded
    };
    Ok(PhotoScene { image, rgb, gray })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn processing_size_matches_python() {
        assert_eq!(processing_size(1080, 1620), (853, 1280));
        assert_eq!(processing_size(1215, 1620), (960, 1280));
        assert_eq!(processing_size(1280, 720), (1280, 720));
        assert_eq!(processing_size(6000, 4000), (1280, 853));
        assert_eq!(processing_size(4000, 3000), (1280, 960));
    }
}
