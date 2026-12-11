//! Perceptual hashes for duplicate detection (`app/phash.py`, PLAN.md §5.7).
//!
//! Images: `imagehash.phash(img)` (hash_size 8, highfreq_factor 4) on the
//! image as opened, without EXIF transpose: Pillow `convert("L")`, LANCZOS
//! resize to 32×32, unnormalized DCT-II along both axes, the low 8×8 block
//! compared against its median. Videos: per-bit majority of the frame hashes
//! at [`video_sample_timestamps`]; grabbing the frames is `omoide-media`'s
//! job.

use image::{DynamicImage, GrayImage};

use crate::pillow::{Resample, resize_gray};

const HASH_SIZE: usize = 8;
const IMG_SIZE: usize = HASH_SIZE * 4;
/// `_generate_video_perceptual_hash`'s `target_samples`.
pub const VIDEO_TARGET_SAMPLES: usize = 8;

/// Pillow's `L24(rgb) >> 16` (ITU-R 601-2 luma in 16-bit fixed point).
fn luma(r: u8, g: u8, b: u8) -> u8 {
    ((u32::from(r) * 19595 + u32::from(g) * 38470 + u32::from(b) * 7471 + 0x8000) >> 16) as u8
}

/// `img.convert("L")` for the modes Pillow opens the decoded image as:
/// RGB/RGBA/P (expanded by the decoder) take the luma of the colour and ignore
/// alpha; `I;16` clips at 255 (`I16_L`); 16-bit RGB files open as 8-bit RGB
/// from the high bytes (`RGB;16B`).
pub fn pillow_convert_l(img: &DynamicImage) -> GrayImage {
    fn rgb_luma(w: u32, h: u32, px: impl Iterator<Item = [u8; 3]>) -> GrayImage {
        GrayImage::from_raw(w, h, px.map(|[r, g, b]| luma(r, g, b)).collect()).expect("image size")
    }
    let (w, h) = (img.width(), img.height());
    match img {
        DynamicImage::ImageLuma8(g) => g.clone(),
        DynamicImage::ImageLumaA8(g) => {
            GrayImage::from_raw(w, h, g.pixels().map(|p| p.0[0]).collect()).expect("image size")
        }
        DynamicImage::ImageLuma16(g) => {
            GrayImage::from_raw(w, h, g.pixels().map(|p| p.0[0].min(255) as u8).collect())
                .expect("image size")
        }
        DynamicImage::ImageLumaA16(g) => {
            GrayImage::from_raw(w, h, g.pixels().map(|p| p.0[0].min(255) as u8).collect())
                .expect("image size")
        }
        DynamicImage::ImageRgb8(i) => rgb_luma(w, h, &mut i.pixels().map(|p| p.0)),
        DynamicImage::ImageRgba8(i) => {
            rgb_luma(w, h, &mut i.pixels().map(|p| [p.0[0], p.0[1], p.0[2]]))
        }
        DynamicImage::ImageRgb16(i) => {
            rgb_luma(w, h, &mut i.pixels().map(|p| p.0.map(|c| (c >> 8) as u8)))
        }
        DynamicImage::ImageRgba16(i) => rgb_luma(
            w,
            h,
            &mut i
                .pixels()
                .map(|p| [p.0[0], p.0[1], p.0[2]].map(|c| (c >> 8) as u8)),
        ),
        other => {
            let rgb = other.to_rgb8();
            rgb_luma(w, h, &mut rgb.pixels().map(|p| p.0))
        }
    }
}

/// `scipy.fftpack.dct(x)` (type II, no normalization):
/// `y[k] = 2 Σ x[n] cos(π k (2n+1) / 2N)`, by the even/odd split
/// (`y[2m]` is the half-length DCT of `x[n] + x[N-1-n]`, odd `k` sum
/// `x[n] - x[N-1-n]`). Like FFTPACK, constant or mirror-symmetric input gives
/// exactly zero coefficients; a direct sum leaves ~1e-13 noise there, which
/// flips the median comparison of flat images (F64).
fn dct2(x: &[f64]) -> Vec<f64> {
    let n = x.len();
    if n == 1 {
        return vec![2.0 * x[0]];
    }
    let half = n / 2;
    let u: Vec<f64> = (0..half).map(|i| x[i] + x[n - 1 - i]).collect();
    let v: Vec<f64> = (0..half).map(|i| x[i] - x[n - 1 - i]).collect();
    let even = dct2(&u);
    let mut y = vec![0.0; n];
    for (m, e) in even.into_iter().enumerate() {
        y[2 * m] = e;
    }
    for k in (1..n).step_by(2) {
        y[k] = 2.0
            * v.iter()
                .enumerate()
                .map(|(i, vi)| {
                    vi * (std::f64::consts::PI * k as f64 * (2 * i + 1) as f64 / (2 * n) as f64)
                        .cos()
                })
                .sum::<f64>();
    }
    y
}

/// The 64 hash bits of an `L` image, row-major, first bit in the MSB.
pub fn phash_gray(gray: &GrayImage) -> u64 {
    let small = resize_gray(gray, IMG_SIZE as u32, IMG_SIZE as u32, Resample::Lanczos);
    let px = small.as_raw();
    // dct(axis=0): per column; keep the first 8 frequencies.
    let cols: Vec<Vec<f64>> = (0..IMG_SIZE)
        .map(|c| {
            let column: Vec<f64> = (0..IMG_SIZE)
                .map(|r| f64::from(px[r * IMG_SIZE + c]))
                .collect();
            dct2(&column)
        })
        .collect();
    // dct(axis=1) of the low rows.
    let mut low = [0f64; HASH_SIZE * HASH_SIZE];
    for k in 0..HASH_SIZE {
        let row: Vec<f64> = cols.iter().map(|c| c[k]).collect();
        low[k * HASH_SIZE..][..HASH_SIZE].copy_from_slice(&dct2(&row)[..HASH_SIZE]);
    }
    let mut sorted = low;
    sorted.sort_by(f64::total_cmp);
    let mid = sorted.len() / 2;
    let med = (sorted[mid - 1] + sorted[mid]) / 2.0;
    low.iter()
        .fold(0u64, |acc, &v| (acc << 1) | u64::from(v > med))
}

/// `str(imagehash.phash(img))`.
pub fn phash_image(img: &DynamicImage) -> String {
    to_hex(phash_gray(&pillow_convert_l(img)))
}

/// imagehash's `_binary_array_to_hex` for 64 bits.
pub fn to_hex(bits: u64) -> String {
    format!("{bits:016x}")
}

/// Parses a stored 16-char hex hash.
pub fn from_hex(hash: &str) -> Option<u64> {
    u64::from_str_radix(hash, 16).ok()
}

/// `ImageHash.__sub__`: the number of differing bits.
pub fn hamming(a: u64, b: u64) -> u32 {
    (a ^ b).count_ones()
}

/// Per-bit majority (`mean(axis=0) >= 0.5`) of the frame hashes; `None`
/// without any.
pub fn majority_hash(hashes: &[u64]) -> Option<u64> {
    if hashes.is_empty() {
        return None;
    }
    let n = hashes.len();
    Some((0..64).fold(0u64, |acc, bit| {
        let ones = hashes.iter().filter(|h| (*h >> bit) & 1 == 1).count();
        acc | (u64::from(2 * ones >= n) << bit)
    }))
}

/// The seek positions (seconds) of `_generate_video_perceptual_hash`:
/// `duration` is the media's (≤ 0 when unknown, then derived from
/// `frame_count / fps`); `fps` and `frame_count` are the container's
/// (`CAP_PROP_FPS`, `CAP_PROP_FRAME_COUNT`, 0 when unknown).
pub fn video_sample_timestamps(duration: f64, fps: f64, frame_count: i64) -> Vec<f64> {
    let target = VIDEO_TARGET_SAMPLES as i64;
    let mut duration = duration;
    if duration <= 0.0 && fps > 0.0 && frame_count > 0 {
        duration = frame_count as f64 / fps;
    }
    if duration > 0.0 {
        let samples = if frame_count != 0 {
            target.min(frame_count)
        } else {
            target
        }
        .max(1);
        let stop = (duration - 1.0 / fps.max(1.0)).max(0.0);
        // np.linspace(0, stop, n, endpoint=False)
        let step = stop / samples as f64;
        return (0..samples).map(|i| i as f64 * step).collect();
    }
    if fps > 0.0 && frame_count > 0 {
        // np.linspace(0, frame_count - 1, k, dtype=int64) / fps
        let k = target.min(frame_count);
        let stop = (frame_count - 1) as f64;
        return (0..k)
            .map(|i| {
                let v = if k > 1 && i == k - 1 {
                    stop
                } else if k > 1 {
                    i as f64 * (stop / (k - 1) as f64)
                } else {
                    0.0
                };
                v as i64 as f64 / fps
            })
            .collect();
    }
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dct_matches_direct_sum_and_flat_input_is_exact() {
        let x: Vec<f64> = (0..32).map(|i| f64::from((i * 37 + 11) % 256)).collect();
        let y = dct2(&x);
        for (k, yk) in y.iter().enumerate() {
            let direct: f64 = 2.0
                * x.iter()
                    .enumerate()
                    .map(|(n, xn)| {
                        xn * (std::f64::consts::PI * k as f64 * (2 * n + 1) as f64 / 64.0).cos()
                    })
                    .sum::<f64>();
            assert!((yk - direct).abs() < 1e-9, "{k}: {yk} vs {direct}");
        }
        let flat = dct2(&[255.0; 32]);
        assert_eq!(flat[0], 2.0 * 255.0 * 32.0);
        assert!(flat[1..].iter().all(|v| *v == 0.0));
        let gray = GrayImage::from_pixel(100, 60, image::Luma([255]));
        assert_eq!(to_hex(phash_gray(&gray)), "8000000000000000");
    }

    #[test]
    fn hex_round_trip_and_hamming() {
        assert_eq!(to_hex(0x0f), "000000000000000f");
        assert_eq!(from_hex("859c308f9d998ecd"), Some(0x859c_308f_9d99_8ecd));
        assert_eq!(hamming(0b1011, 0b0110), 3);
    }

    #[test]
    fn majority_ties_round_up() {
        assert_eq!(majority_hash(&[]), None);
        assert_eq!(majority_hash(&[0b10, 0b01]), Some(0b11));
        assert_eq!(majority_hash(&[0b110, 0b100, 0b001]), Some(0b100));
    }

    #[test]
    fn timestamps_match_numpy() {
        // np.linspace(0, max(10 - 1/25, 0), 8, endpoint=False)
        let ts = video_sample_timestamps(10.0, 25.0, 250);
        let want = [0.0, 1.245, 2.49, 3.735, 4.98, 6.225, 7.47, 8.715];
        assert_eq!(ts.len(), 8);
        for (a, b) in ts.iter().zip(want) {
            assert!((a - b).abs() < 1e-12, "{a} vs {b}");
        }
        // Fewer frames than samples; duration from the frame count.
        assert_eq!(video_sample_timestamps(0.0, 2.0, 3).len(), 3);
        // No duration, no fps: nothing to seek to.
        assert!(video_sample_timestamps(0.0, 0.0, 0).is_empty());
        // Unknown frame count keeps 8 samples.
        assert_eq!(video_sample_timestamps(4.0, 0.0, 0).len(), 8);
    }

    #[test]
    fn pillow_luma_and_i16_clip() {
        assert_eq!(luma(255, 255, 255), 255);
        assert_eq!(luma(255, 0, 0), 76);
        assert_eq!(luma(0, 255, 0), 150);
        assert_eq!(luma(0, 0, 255), 29);
        let g16 = image::ImageBuffer::<image::Luma<u16>, _>::from_raw(3, 1, vec![7u16, 255, 4000])
            .unwrap();
        let l = pillow_convert_l(&DynamicImage::ImageLuma16(g16));
        assert_eq!(l.as_raw(), &[7, 255, 255]);
    }
}
