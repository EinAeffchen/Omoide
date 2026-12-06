//! Bit-exact port of Pillow's `Image.resize` for 8-bit images
//! (`libImaging/Resample.c`, Pillow 13): separable convolution with the
//! filter support widened by the downscale factor (antialiasing), 22-bit
//! fixed-point coefficients, horizontal pass first (only over the rows the
//! vertical pass needs) unless the height shrinks more than twice as much as
//! the width, each pass rounded and clipped to `u8`.
//!
//! CLIP preprocessing resizes with it (`ClipEncoder.preprocess`); later the
//! thumbnails and other models that call `PIL.Image.resize` reuse it.

use image::{GrayImage, RgbImage};

/// `PIL.Image.Resampling` filters used by Omoide.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resample {
    Nearest,
    Bilinear,
    Bicubic,
    /// `LANCZOS` (`ANTIALIAS`): sinc windowed by sinc, support 3.
    Lanczos,
}

impl Resample {
    /// The `interpolation` names of open_clip's `preprocess_cfg.json`.
    pub fn from_name(name: &str) -> Option<Resample> {
        match name {
            "nearest" => Some(Resample::Nearest),
            "bilinear" => Some(Resample::Bilinear),
            "bicubic" => Some(Resample::Bicubic),
            "lanczos" => Some(Resample::Lanczos),
            _ => None,
        }
    }

    fn support(self) -> f64 {
        match self {
            Resample::Nearest => 0.0,
            Resample::Bilinear => 1.0,
            Resample::Bicubic => 2.0,
            Resample::Lanczos => 3.0,
        }
    }

    fn filter(self, x: f64) -> f64 {
        // Pillow's lanczos_filter tests `-3 <= x < 3` on the signed value.
        if self == Resample::Lanczos {
            return if (-3.0..3.0).contains(&x) {
                sinc(x) * sinc(x / 3.0)
            } else {
                0.0
            };
        }
        let x = x.abs();
        match self {
            Resample::Nearest => 0.0,
            Resample::Bilinear => {
                if x < 1.0 {
                    1.0 - x
                } else {
                    0.0
                }
            }
            Resample::Bicubic => {
                const A: f64 = -0.5;
                if x < 1.0 {
                    ((A + 2.0) * x - (A + 3.0)) * x * x + 1.0
                } else if x < 2.0 {
                    (((x - 5.0) * x + 8.0) * x - 4.0) * A
                } else {
                    0.0
                }
            }
            Resample::Lanczos => unreachable!(),
        }
    }
}

/// Pillow's `sinc_filter`.
fn sinc(x: f64) -> f64 {
    if x == 0.0 {
        return 1.0;
    }
    let x = x * std::f64::consts::PI;
    x.sin() / x
}

const PRECISION_BITS: u32 = 32 - 8 - 2;

/// `precompute_coeffs` + `normalize_coeffs_8bpc`: per output pixel the first
/// input index, the tap count and `ksize` fixed-point weights.
struct Coeffs {
    ksize: usize,
    bounds: Vec<(usize, usize)>,
    kk: Vec<i32>,
}

fn precompute_coeffs(
    in_size: usize,
    in0: f64,
    in1: f64,
    out_size: usize,
    filter: Resample,
) -> Coeffs {
    let scale = (in1 - in0) / out_size as f64;
    let filterscale = scale.max(1.0);
    let support = filter.support() * filterscale;
    let ksize = support.ceil() as usize * 2 + 1;
    let mut bounds = Vec::with_capacity(out_size);
    let mut kk = vec![0i32; out_size * ksize];
    let mut weights = vec![0f64; ksize];
    for xx in 0..out_size {
        let center = in0 + (xx as f64 + 0.5) * scale;
        let ss = 1.0 / filterscale;
        // C `(int)` truncates toward zero; the clamps make it a floor here.
        let xmin = ((center - support + 0.5) as i64).max(0) as usize;
        let xmax = ((center + support + 0.5) as i64).min(in_size as i64) as usize;
        let taps = xmax.saturating_sub(xmin);
        let mut ww = 0.0;
        for (x, w) in weights.iter_mut().enumerate().take(taps) {
            *w = filter.filter((x as f64 + xmin as f64 - center + 0.5) * ss);
            ww += *w;
        }
        let k = &mut kk[xx * ksize..(xx + 1) * ksize];
        for x in 0..taps {
            let w = if ww != 0.0 {
                weights[x] / ww
            } else {
                weights[x]
            };
            let fixed = w * f64::from(1u32 << PRECISION_BITS);
            k[x] = if w < 0.0 {
                (-0.5 + fixed) as i32
            } else {
                (0.5 + fixed) as i32
            };
        }
        bounds.push((xmin, taps));
    }
    Coeffs { ksize, bounds, kk }
}

#[inline]
fn clip8(v: i32) -> u8 {
    (v >> PRECISION_BITS).clamp(0, 255) as u8
}

/// Resizes interleaved 8-bit pixels (`channels` per pixel) like Pillow.
pub fn resize_u8(
    src: &[u8],
    width: usize,
    height: usize,
    channels: usize,
    out_w: usize,
    out_h: usize,
    filter: Resample,
) -> Vec<u8> {
    assert_eq!(src.len(), width * height * channels, "buffer size");
    if out_w == width && out_h == height {
        return src.to_vec();
    }
    if filter == Resample::Nearest {
        return resize_nearest(src, width, height, channels, out_w, out_h);
    }
    let need_h = out_w != width;
    let need_v = out_h != height;
    let horiz = precompute_coeffs(width, 0.0, width as f64, out_w, filter);
    let vert = precompute_coeffs(height, 0.0, height as f64, out_h, filter);
    // "If height is being scaled down more than twice the amount the width
    // is, run the vertical pass first" (Pillow >= 10.2, PLAN.md §16 F61).
    let (dh, dw) = (height as i64 - out_h as i64, width as i64 - out_w as i64);
    let horizontal_first = !(dh > 0 && dh > dw * 2);

    if horizontal_first {
        let mut vbounds = vert.bounds.clone();
        let mut cur = std::borrow::Cow::Borrowed(src);
        if need_h {
            // Only the source rows the vertical pass reads.
            let first = vert.bounds[0].0;
            let (lmin, ltaps) = vert.bounds[out_h - 1];
            for b in &mut vbounds {
                b.0 -= first;
            }
            cur = std::borrow::Cow::Owned(horizontal_pass(
                src,
                width,
                first,
                lmin + ltaps - first,
                channels,
                &horiz,
            ));
        }
        if !need_v {
            return cur.into_owned();
        }
        let cur_w = if need_h { out_w } else { width };
        vertical_pass(&cur, cur_w, &vbounds, channels, &vert)
    } else {
        let tmp = if need_v {
            vertical_pass(src, width, &vert.bounds, channels, &vert)
        } else {
            src.to_vec()
        };
        if !need_h {
            return tmp;
        }
        horizontal_pass(&tmp, width, 0, out_h, channels, &horiz)
    }
}

/// `ResampleHorizontal_8bpc` over `rows` source rows starting at `first`.
fn horizontal_pass(
    src: &[u8],
    width: usize,
    first: usize,
    rows: usize,
    channels: usize,
    horiz: &Coeffs,
) -> Vec<u8> {
    let out_w = horiz.bounds.len();
    let half = 1i32 << (PRECISION_BITS - 1);
    let mut tmp = vec![0u8; out_w * rows * channels];
    for y in 0..rows {
        let row = &src[(y + first) * width * channels..(y + first + 1) * width * channels];
        for xx in 0..out_w {
            let (xmin, taps) = horiz.bounds[xx];
            let k = &horiz.kk[xx * horiz.ksize..xx * horiz.ksize + taps];
            for c in 0..channels {
                let mut ss = half;
                for (x, &kx) in k.iter().enumerate() {
                    ss += i32::from(row[(x + xmin) * channels + c]) * kx;
                }
                tmp[(y * out_w + xx) * channels + c] = clip8(ss);
            }
        }
    }
    tmp
}

/// `ResampleVertical_8bpc` with (possibly shifted) row bounds.
fn vertical_pass(
    src: &[u8],
    width: usize,
    bounds: &[(usize, usize)],
    channels: usize,
    vert: &Coeffs,
) -> Vec<u8> {
    let out_h = bounds.len();
    let half = 1i32 << (PRECISION_BITS - 1);
    let mut out = vec![0u8; width * out_h * channels];
    for yy in 0..out_h {
        let (ymin, taps) = bounds[yy];
        let k = &vert.kk[yy * vert.ksize..yy * vert.ksize + taps];
        for xx in 0..width {
            for c in 0..channels {
                let mut ss = half;
                for (y, &ky) in k.iter().enumerate() {
                    ss += i32::from(src[((y + ymin) * width + xx) * channels + c]) * ky;
                }
                out[(yy * width + xx) * channels + c] = clip8(ss);
            }
        }
    }
    out
}

/// Pillow's NEAREST resize (an affine transform sampling pixel centers).
/// Floating-point version; Pillow's fixed-point fast path can differ by one
/// source pixel at exact boundaries. No Omoide model uses it (PLAN.md §16).
fn resize_nearest(
    src: &[u8],
    width: usize,
    height: usize,
    channels: usize,
    out_w: usize,
    out_h: usize,
) -> Vec<u8> {
    let (sx, sy) = (width as f64 / out_w as f64, height as f64 / out_h as f64);
    let mut out = vec![0u8; out_w * out_h * channels];
    for y in 0..out_h {
        let yi = ((y as f64 + 0.5) * sy) as usize;
        for x in 0..out_w {
            let xi = ((x as f64 + 0.5) * sx) as usize;
            let s = (yi.min(height - 1) * width + xi.min(width - 1)) * channels;
            out[(y * out_w + x) * channels..][..channels].copy_from_slice(&src[s..s + channels]);
        }
    }
    out
}

/// `Image.resize((w, h), filter)` for an RGB image.
pub fn resize_rgb(img: &RgbImage, out_w: u32, out_h: u32, filter: Resample) -> RgbImage {
    let data = resize_u8(
        img.as_raw(),
        img.width() as usize,
        img.height() as usize,
        3,
        out_w as usize,
        out_h as usize,
        filter,
    );
    RgbImage::from_raw(out_w, out_h, data).expect("resize output size")
}

/// `Image.resize((w, h), filter)` for an `L` image.
pub fn resize_gray(img: &GrayImage, out_w: u32, out_h: u32, filter: Resample) -> GrayImage {
    let data = resize_u8(
        img.as_raw(),
        img.width() as usize,
        img.height() as usize,
        1,
        out_w as usize,
        out_h as usize,
        filter,
    );
    GrayImage::from_raw(out_w, out_h, data).expect("resize output size")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Height shrinking more than twice as much as the width runs the
    /// vertical pass first (Pillow 13.0.0 references).
    #[test]
    fn vertical_pass_first() {
        let pattern = |w: usize, h: usize| -> Vec<u8> {
            (0..h)
                .flat_map(|y| {
                    (0..w).flat_map(move |x| {
                        (0..3).map(move |c| ((x * 7 + y * 13 + c * 29 + (x * y) % 17) % 256) as u8)
                    })
                })
                .collect()
        };
        let sha = |v: &[u8]| {
            use sha2::{Digest, Sha256};
            Sha256::digest(v)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        };
        for (w, h, ow, oh, f, want) in [
            (
                276,
                438,
                384,
                384,
                Resample::Bilinear,
                "6e81add3f8039b5d824664924fd0672bdb258c3c0e85f3bf517e35834c253074",
            ),
            (
                661,
                1006,
                384,
                384,
                Resample::Bilinear,
                "1d27223f884a7e56795c339e37df24ed7f3bcdbda574992f624f9875f6ca7ebb",
            ),
            (
                37,
                90,
                30,
                20,
                Resample::Bicubic,
                "37284bf5b720c9dd09caa7396dc25143b7a1a5c0f3d706211d7fc1c6ae670d7b",
            ),
        ] {
            assert_eq!(
                sha(&resize_u8(&pattern(w, h), w, h, 3, ow, oh, f)),
                want,
                "{w}x{h} -> {ow}x{oh}"
            );
        }
    }

    /// References from Pillow 13.0.0 (`Image.frombytes(...).resize(...)`).
    #[test]
    fn matches_pillow() {
        let src: Vec<u8> = (0..15).map(|v| v * 10).collect();
        assert_eq!(resize_u8(&src, 5, 3, 1, 5, 3, Resample::Bicubic), src);
        assert_eq!(
            resize_u8(&src, 5, 3, 1, 10, 6, Resample::Bicubic),
            [
                0, 0, 3, 9, 14, 19, 24, 29, 34, 37, 8, 10, 15, 21, 26, 31, 36, 41, 46, 49, 35, 37,
                42, 48, 53, 58, 63, 68, 73, 76, 63, 67, 72, 78, 83, 88, 93, 98, 103, 106, 91, 94,
                99, 105, 110, 115, 120, 125, 130, 133, 103, 106, 111, 117, 122, 127, 132, 137, 142,
                145
            ]
        );
        assert_eq!(resize_u8(&src, 5, 3, 1, 2, 1, Resample::Bilinear), [60, 80]);
        assert_eq!(
            resize_u8(&src, 5, 3, 1, 3, 7, Resample::Bicubic),
            [
                0, 15, 31, 8, 24, 40, 29, 45, 61, 54, 70, 86, 79, 95, 111, 100, 116, 132, 109, 125,
                141
            ]
        );
        let rgb: Vec<u8> = (0..23)
            .flat_map(|y| {
                (0..37)
                    .flat_map(move |x| (0..3).map(move |c| ((x * 7 + y * 13 + c * 29) % 251) as u8))
            })
            .collect();
        let sha = |v: &[u8]| {
            use sha2::{Digest, Sha256};
            Sha256::digest(v)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        };
        let down = resize_u8(&rgb, 37, 23, 3, 16, 11, Resample::Bicubic);
        assert_eq!(
            down[..12],
            [13, 42, 71, 28, 57, 86, 45, 74, 103, 61, 90, 119]
        );
        assert_eq!(
            sha(&down),
            "ba8dfb6ab7d4031d124b75d052cdd55abebadb9d521bfd5d6ff0fbf727173117"
        );
        let up = resize_u8(&rgb, 37, 23, 3, 80, 50, Resample::Bicubic);
        assert_eq!(
            sha(&up),
            "420d1c6b2f4fa90f148a11ae881df2bb53753c76e680bfd72fb694c644c744f2"
        );
    }
}
