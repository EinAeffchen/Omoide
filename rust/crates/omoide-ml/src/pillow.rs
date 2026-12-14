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

/// `precompute_coeffs` (+ `normalize_coeffs_8bpc` for `kk`): per output
/// pixel the first input index, the tap count and `ksize` weights, as
/// normalized doubles (`kd`, the 16-bit passes) and 22-bit fixed point
/// (`kk`, the 8-bit passes).
struct Coeffs {
    ksize: usize,
    bounds: Vec<(usize, usize)>,
    kk: Vec<i32>,
    kd: Vec<f64>,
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
    let mut kd = vec![0f64; out_size * ksize];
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
        let d = &mut kd[xx * ksize..(xx + 1) * ksize];
        for x in 0..taps {
            let w = if ww != 0.0 {
                weights[x] / ww
            } else {
                weights[x]
            };
            d[x] = w;
            let fixed = w * f64::from(1u32 << PRECISION_BITS);
            k[x] = if w < 0.0 {
                (-0.5 + fixed) as i32
            } else {
                (0.5 + fixed) as i32
            };
        }
        bounds.push((xmin, taps));
    }
    Coeffs {
        ksize,
        bounds,
        kk,
        kd,
    }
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
    let full = [0.0, 0.0, width as f64, height as f64];
    resize_u8_box(src, width, height, channels, full, out_w, out_h, filter)
}

/// `Image.resize(size, filter, box)` without `reducing_gap`: the source
/// region `box = (x0, y0, x1, y1)` (fractional; passed to C as `float`)
/// resampled to `out_w × out_h`.
#[allow(clippy::too_many_arguments)]
pub fn resize_u8_box(
    src: &[u8],
    width: usize,
    height: usize,
    channels: usize,
    bx: [f64; 4],
    out_w: usize,
    out_h: usize,
    filter: Resample,
) -> Vec<u8> {
    assert_eq!(src.len(), width * height * channels, "buffer size");
    let bx = bx.map(|v| f64::from(v as f32));
    let (need_h, need_v) = needs_passes(width, height, bx, out_w, out_h);
    if !need_h && !need_v {
        return src.to_vec();
    }
    if filter == Resample::Nearest {
        return resize_nearest(src, width, height, channels, bx, out_w, out_h);
    }
    let horiz = precompute_coeffs(width, bx[0], bx[2], out_w, filter);
    let vert = precompute_coeffs(height, bx[1], bx[3], out_h, filter);
    let pass_h = |src: &[u8], first: usize, rows: usize| {
        horizontal_pass(src, width, first, rows, channels, &horiz)
    };
    let pass_v = |src: &[u8], w: usize, bounds: &[(usize, usize)]| {
        vertical_pass(src, w, bounds, channels, &vert)
    };
    two_pass(
        src, width, height, out_w, out_h, need_h, need_v, &vert, pass_h, pass_v,
    )
}

/// `need_horizontal`/`need_vertical` of `ImagingResampleInner`; like the
/// C code, the box end is compared with the *output* size.
fn needs_passes(
    width: usize,
    height: usize,
    bx: [f64; 4],
    out_w: usize,
    out_h: usize,
) -> (bool, bool) {
    (
        out_w != width || bx[0] != 0.0 || bx[2] != out_w as f64,
        out_h != height || bx[1] != 0.0 || bx[3] != out_h as f64,
    )
}

/// The pass order of `ImagingResampleInner`: horizontal first (only over
/// the source rows the vertical pass reads) unless the height shrinks more
/// than twice as much as the width (Pillow >= 10.2, PLAN.md §16 F61).
#[allow(clippy::too_many_arguments)]
fn two_pass<T: Clone>(
    src: &[T],
    width: usize,
    height: usize,
    out_w: usize,
    out_h: usize,
    need_h: bool,
    need_v: bool,
    vert: &Coeffs,
    pass_h: impl Fn(&[T], usize, usize) -> Vec<T>,
    pass_v: impl Fn(&[T], usize, &[(usize, usize)]) -> Vec<T>,
) -> Vec<T> {
    let (dh, dw) = (height as i64 - out_h as i64, width as i64 - out_w as i64);
    let horizontal_first = !(dh > 0 && dh > dw * 2);
    if horizontal_first {
        let mut vbounds = vert.bounds.clone();
        let mut cur = std::borrow::Cow::Borrowed(src);
        if need_h {
            let (first, rows) = if need_v {
                let first = vert.bounds[0].0;
                let (lmin, ltaps) = vert.bounds[out_h - 1];
                for b in &mut vbounds {
                    b.0 -= first;
                }
                (first, lmin + ltaps - first)
            } else {
                (0, height)
            };
            cur = std::borrow::Cow::Owned(pass_h(src, first, rows));
        }
        if !need_v {
            return cur.into_owned();
        }
        let cur_w = if need_h { out_w } else { width };
        pass_v(&cur, cur_w, &vbounds)
    } else {
        let tmp = if need_v {
            pass_v(src, width, &vert.bounds)
        } else {
            src.to_vec()
        };
        if !need_h {
            return tmp;
        }
        pass_h(&tmp, 0, out_h)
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
            if channels == 1 {
                let pixels = &row[xmin..xmin + taps];
                let ss = pixels.iter().zip(k).fold(half, |sum, (&pixel, &weight)| {
                    sum + i32::from(pixel) * weight
                });
                tmp[y * out_w + xx] = clip8(ss);
                continue;
            }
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

/// `Image.resize(size, filter, box)` for an `I;16` image (one 16-bit
/// channel): `ResampleHorizontal_16bpc`/`ResampleVertical_16bpc`, double
/// weights, `ROUND_UP`, and each byte clipped on its own like the C code
/// (`CLIP8(v % 256)`, `CLIP8(v >> 8)`).
pub fn resize_u16_box(
    src: &[u16],
    width: usize,
    height: usize,
    bx: [f64; 4],
    out_w: usize,
    out_h: usize,
    filter: Resample,
) -> Vec<u16> {
    assert_eq!(src.len(), width * height, "buffer size");
    let bx = bx.map(|v| f64::from(v as f32));
    let (need_h, need_v) = needs_passes(width, height, bx, out_w, out_h);
    if !need_h && !need_v {
        return src.to_vec();
    }
    if filter == Resample::Nearest {
        let bytes: Vec<u8> = src.iter().flat_map(|v| v.to_ne_bytes()).collect();
        let out = resize_nearest(&bytes, width, height, 2, bx, out_w, out_h);
        return out
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| u16::from_ne_bytes(*b))
            .collect();
    }
    let horiz = precompute_coeffs(width, bx[0], bx[2], out_w, filter);
    let vert = precompute_coeffs(height, bx[1], bx[3], out_h, filter);
    let store = |ss: f64| -> u16 {
        // ROUND_UP: (int)(f >= 0 ? f + 0.5 : f - 0.5)
        let v = if ss >= 0.0 { ss + 0.5 } else { ss - 0.5 } as i32;
        let lo = (v % 256).clamp(0, 255) as u16;
        let hi = (v >> 8).clamp(0, 255) as u16;
        lo | (hi << 8)
    };
    let pass_h = |src: &[u16], first: usize, rows: usize| {
        let mut out = vec![0u16; out_w * rows];
        for y in 0..rows {
            let row = &src[(y + first) * width..(y + first + 1) * width];
            for xx in 0..out_w {
                let (xmin, taps) = horiz.bounds[xx];
                let k = &horiz.kd[xx * horiz.ksize..xx * horiz.ksize + taps];
                let ss: f64 = k
                    .iter()
                    .enumerate()
                    .map(|(x, &w)| f64::from(row[x + xmin]) * w)
                    .fold(0.0, |a, b| a + b);
                out[y * out_w + xx] = store(ss);
            }
        }
        out
    };
    let pass_v = |src: &[u16], w: usize, bounds: &[(usize, usize)]| {
        let mut out = vec![0u16; w * bounds.len()];
        for (yy, &(ymin, taps)) in bounds.iter().enumerate() {
            let k = &vert.kd[yy * vert.ksize..yy * vert.ksize + taps];
            for xx in 0..w {
                let ss: f64 = k
                    .iter()
                    .enumerate()
                    .map(|(y, &kw)| f64::from(src[(y + ymin) * w + xx]) * kw)
                    .fold(0.0, |a, b| a + b);
                out[yy * w + xx] = store(ss);
            }
        }
        out
    };
    two_pass(
        src, width, height, out_w, out_h, need_h, need_v, &vert, pass_h, pass_v,
    )
}

/// Pillow's NEAREST resize: an affine transform with `a = (box width /
/// out_w, box x0, box height / out_h, box y0)` (`ImagingScaleAffine`): the
/// source coordinate starts at `x0 + a/2` and *accumulates* `+= a` per pixel
/// (which differs from `a·(x + 0.5)` in the last bit often enough to pick
/// another pixel), truncated by `COORD`; pixels mapped outside the source
/// stay 0.
fn resize_nearest(
    src: &[u8],
    width: usize,
    height: usize,
    channels: usize,
    bx: [f64; 4],
    out_w: usize,
    out_h: usize,
) -> Vec<u8> {
    // `(double)(box[2] - box[0]) / xsize`: the C box is `float`, so the span
    // is a float difference (F53: one pixel moves for some fractional boxes).
    let span = |a: f64, b: f64| f64::from(b as f32 - a as f32);
    let a0 = span(bx[0], bx[2]) / out_w as f64;
    let a4 = span(bx[1], bx[3]) / out_h as f64;
    let coord = |v: f64, size: usize| -> Option<usize> {
        let i = if v < 0.0 { -1 } else { v as i64 };
        (0..size as i64).contains(&i).then_some(i as usize)
    };
    let mut xo = bx[0] + a0 * 0.5;
    let xin: Vec<Option<usize>> = (0..out_w)
        .map(|_| {
            let xi = coord(xo, width);
            xo += a0;
            xi
        })
        .collect();
    let mut out = vec![0u8; out_w * out_h * channels];
    let mut yo = bx[1] + a4 * 0.5;
    for y in 0..out_h {
        let yi = coord(yo, height);
        yo += a4;
        let Some(yi) = yi else {
            continue;
        };
        for (x, xi) in xin.iter().enumerate() {
            if let Some(xi) = xi {
                let s = (yi * width + xi) * channels;
                out[(y * out_w + x) * channels..][..channels]
                    .copy_from_slice(&src[s..s + channels]);
            }
        }
    }
    out
}

/// `Image.reduce((fx, fy), box)` for 8-bit pixels (`libImaging/Reduce.c`):
/// each output pixel averages an `fx × fy` block of the integer source box
/// `(x0, y0, x1, y1)`; the last column/row average the partial blocks
/// (`ImagingReduceCorners`). Rounding: `((sum + n / 2) * (2^32 / (256 n)))
/// >> 24` with the multiplier computed in `float`. Returns the pixels and
/// the output size `ceil(box / factor)`.
pub fn reduce_u8(
    src: &[u8],
    width: usize,
    channels: usize,
    (fx, fy): (usize, usize),
    [x0, y0, x1, y1]: [usize; 4],
) -> (Vec<u8>, usize, usize) {
    let (bw, bh) = (x1 - x0, y1 - y0);
    let (ow, oh) = (bw.div_ceil(fx), bh.div_ceil(fy));
    let mut out = vec![0u8; ow * oh * channels];
    for y in 0..oh {
        let ys = y0 + y * fy;
        let ye = (ys + fy).min(y1);
        for x in 0..ow {
            let xs = x0 + x * fx;
            let xe = (xs + fx).min(x1);
            let n = ((xe - xs) * (ye - ys)) as u32;
            // division_UINT32(n, 8): (UINT32)((float)2^32 / (float)(256 n))
            let multiplier = (4_294_967_296.0f32 / (256 * n) as f32) as u32;
            let amend = n / 2;
            for c in 0..channels {
                let mut ss = 0u32;
                for yy in ys..ye {
                    let row = &src[yy * width * channels..];
                    for xx in xs..xe {
                        ss += u32::from(row[xx * channels + c]);
                    }
                }
                out[(y * ow + x) * channels + c] =
                    (ss.wrapping_add(amend).wrapping_mul(multiplier) >> 24) as u8;
            }
        }
    }
    (out, ow, oh)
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

    /// F53/LATER-3: NEAREST with a fractional box takes the span as a float
    /// difference like Pillow's C `box` (Pillow 13.0.0: 1792 → 1083 over
    /// 343.85..1521.64 picks column 1495 at x = 1058; the f64 span gave 1494).
    /// Checked against Pillow on 4000 random sizes and boxes: all identical.
    #[test]
    fn nearest_box_span_is_float() {
        let src: Vec<u8> = (0..1792u32).flat_map(|x| x.to_le_bytes()).collect();
        let bx = [343.8505128096466, 0.0, 1521.644439391418, 1.0];
        let out = resize_u8_box(&src, 1792, 1, 4, bx, 1083, 1, Resample::Nearest);
        let col = |x: usize| u32::from_le_bytes(out[x * 4..x * 4 + 4].try_into().unwrap());
        assert_eq!((col(0), col(1), col(2), col(1058)), (344, 345, 346, 1495));
    }

    /// NEAREST accumulates the step like `ImagingScaleAffine` (Pillow
    /// 13.0.0: 4032 → 360 picks 35 other columns than `a·(x + 0.5)`).
    #[test]
    fn nearest_accumulates() {
        let src: Vec<u8> = (0..4032).map(|x| (x % 256) as u8).collect();
        let out = resize_u8(&src, 4032, 1, 1, 360, 1, Resample::Nearest);
        let a = 4032.0 / 360.0;
        let mut xo = a * 0.5;
        let want: Vec<u8> = (0..360)
            .map(|_| {
                let v = (xo as usize % 256) as u8;
                xo += a;
                v
            })
            .collect();
        assert_eq!(out, want);
        let mult: Vec<u8> = (0..360)
            .map(|x| ((a * (x as f64 + 0.5)) as usize % 256) as u8)
            .collect();
        assert_eq!(out.iter().zip(&mult).filter(|(a, b)| a != b).count(), 35);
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
