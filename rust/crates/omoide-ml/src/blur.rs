//! Blur score (`app/processors/blur.py`, PLAN.md §5.8): variance of the
//! Laplacian after CLAHE, on frames downscaled to at most 512 px. Stored in
//! `Media.laplacian_score`; the median over up to five sampled frames.

use image::GrayImage;

use crate::cv::{Mat, clahe, cvt_rgb2gray, laplacian, np_var_f32, resize_area};
use crate::pillow::{Resample, resize_gray};

/// `_MAX_SIZE`.
pub const MAX_SIZE: usize = 512;
/// `_MAX_SCENES`.
pub const MAX_SCENES: usize = 5;
/// `media.laplacian_score` when no frame could be scored.
pub const NO_SCORE: f64 = -1.0;

/// `_laplacian_score(arr)` for a gray (1 channel) or RGB (3 channels) frame.
pub fn laplacian_score(frame: &Mat) -> f32 {
    let (w, h) = (frame.width, frame.height);
    let resized;
    let mut img = frame;
    if w.max(h) > MAX_SIZE {
        let scale = MAX_SIZE as f64 / w.max(h) as f64;
        resized = resize_area(
            frame,
            (w as f64 * scale) as usize,
            (h as f64 * scale) as usize,
        );
        img = &resized;
    }
    let gray = if img.channels == 3 {
        cvt_rgb2gray(img)
    } else {
        img.clone()
    };
    np_var_f32(&laplacian(&clahe(&gray, 2.0, 8)))
}

/// `app/tasks/blur.py::_score_from_path` after decoding (the
/// `compute_blur_scores` task, P3-9): the `L` image, resized with Pillow
/// BILINEAR to at most 512 px, Laplacian variance **without CLAHE**; so its
/// scores are not on the processor's scale (F67).
pub fn task_score(gray: &GrayImage) -> f32 {
    let (w, h) = (gray.width() as usize, gray.height() as usize);
    let m = w.max(h);
    let small;
    let mut img = gray;
    if m > MAX_SIZE {
        // int(w * _MAX_SIZE / max(w, h)): integer product, true division.
        let nw = ((w * MAX_SIZE) as f64 / m as f64) as u32;
        let nh = ((h * MAX_SIZE) as f64 / m as f64) as u32;
        small = resize_gray(gray, nw, nh, Resample::Bilinear);
        img = &small;
    }
    let mat = Mat::new(
        img.width() as usize,
        img.height() as usize,
        1,
        img.as_raw().clone(),
    );
    np_var_f32(&laplacian(&mat))
}

/// The frames `BlurProcessor.process` scores: all of them, or for more than
/// five `frames[::step][:5]` with `step = len // 5`.
pub fn sample_indices(count: usize) -> Vec<usize> {
    if count <= MAX_SCENES {
        return (0..count).collect();
    }
    let step = count / MAX_SCENES;
    (0..count).step_by(step).take(MAX_SCENES).collect()
}

/// `float(np.median(scores))`, or [`NO_SCORE`] without scores.
pub fn median_score(scores: &[f32]) -> f64 {
    if scores.is_empty() {
        return NO_SCORE;
    }
    let mut v: Vec<f64> = scores.iter().map(|s| f64::from(*s)).collect();
    v.sort_by(f64::total_cmp);
    let mid = v.len() / 2;
    if v.len() % 2 == 1 {
        v[mid]
    } else {
        (v[mid - 1] + v[mid]) / 2.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_score_matches_python() {
        // (x*3 + y*5 + (x*y) % 29) % 256, 900x700 -> Pillow BILINEAR 512x398.
        let gray = GrayImage::from_fn(900, 700, |x, y| {
            image::Luma([((x * 3 + y * 5 + (x * y) % 29) % 256) as u8])
        });
        assert_eq!(task_score(&gray), 2_473.068_8_f32);
    }

    #[test]
    fn sampling_and_median() {
        assert_eq!(sample_indices(3), vec![0, 1, 2]);
        assert_eq!(sample_indices(12), vec![0, 2, 4, 6, 8]);
        assert_eq!(sample_indices(7), vec![0, 1, 2, 3, 4]);
        assert_eq!(median_score(&[]), -1.0);
        assert_eq!(median_score(&[3.0, 1.0, 2.0]), 2.0);
        assert_eq!(median_score(&[4.0, 1.0, 2.0, 3.0]), 2.5);
    }
}
