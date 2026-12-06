//! Ports of the OpenCV 4.11 routines the face pipeline calls on 8-bit
//! interleaved images: `cv2.resize` (default `INTER_LINEAR`), `cv2.warpAffine`
//! (bilinear, constant border) and `cv2.copyMakeBorder` (constant).
//!
//! Both follow OpenCV's fixed-point code paths (`imgproc/src/resize.cpp`,
//! `imgwarp.cpp`), including the SIMD kernels' rounding, so the outputs are
//! bit-identical to what InsightFace sees in Python.

/// An interleaved 8-bit image (`channels` per pixel, row-major).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mat {
    pub width: usize,
    pub height: usize,
    pub channels: usize,
    pub data: Vec<u8>,
}

impl Mat {
    pub fn new(width: usize, height: usize, channels: usize, data: Vec<u8>) -> Mat {
        assert_eq!(data.len(), width * height * channels, "Mat buffer size");
        Mat {
            width,
            height,
            channels,
            data,
        }
    }

    pub fn zeros(width: usize, height: usize, channels: usize) -> Mat {
        Mat::new(width, height, channels, vec![0; width * height * channels])
    }

    pub fn from_rgb(img: &image::RgbImage) -> Mat {
        Mat::new(
            img.width() as usize,
            img.height() as usize,
            3,
            img.as_raw().clone(),
        )
    }

    fn row(&self, y: usize) -> &[u8] {
        let stride = self.width * self.channels;
        &self.data[y * stride..(y + 1) * stride]
    }
}

const INTER_RESIZE_COEF_BITS: u32 = 11;
const INTER_RESIZE_COEF_SCALE: f32 = (1 << INTER_RESIZE_COEF_BITS) as f32;

/// C's `cvRound` (round half to even, as SSE2 `cvtsd2si` does).
#[inline]
fn cv_round(v: f64) -> i32 {
    v.round_ties_even() as i32
}

#[inline]
fn cv_round_f32(v: f32) -> i32 {
    v.round_ties_even() as i32
}

/// `cv2.resize(src, (out_w, out_h))` with the default `INTER_LINEAR`.
pub fn resize_linear(src: &Mat, out_w: usize, out_h: usize) -> Mat {
    if out_w == src.width && out_h == src.height {
        return src.clone();
    }
    let inv_scale_x = out_w as f64 / src.width as f64;
    let inv_scale_y = out_h as f64 / src.height as f64;
    let scale_x = 1.0 / inv_scale_x;
    let scale_y = 1.0 / inv_scale_y;
    // "in case of scale_x && scale_y is equal to 2, INTER_AREA (fast) also
    // is equal to INTER_LINEAR"
    let iscale_x = cv_round(scale_x);
    let iscale_y = cv_round(scale_y);
    let is_area_fast = (scale_x - f64::from(iscale_x)).abs() < f64::EPSILON
        && (scale_y - f64::from(iscale_y)).abs() < f64::EPSILON;
    if is_area_fast && iscale_x == 2 && iscale_y == 2 {
        return resize_area_fast_2x(src, out_w, out_h);
    }
    let cn = src.channels;

    // Horizontal taps (`xofs`, `ialpha`), clamped like OpenCV's border code.
    let mut xofs = Vec::with_capacity(out_w);
    let mut alpha = Vec::with_capacity(out_w);
    for dx in 0..out_w {
        let fx = ((dx as f64 + 0.5) * scale_x - 0.5) as f32;
        let mut sx = fx.floor() as i64;
        let mut fx = fx - sx as f32;
        if sx < 0 {
            fx = 0.0;
            sx = 0;
        }
        if sx >= src.width as i64 - 1 {
            fx = 0.0;
            sx = src.width as i64 - 1;
        }
        xofs.push(sx as usize);
        alpha.push((
            cv_round_f32((1.0 - fx) * INTER_RESIZE_COEF_SCALE),
            cv_round_f32(fx * INTER_RESIZE_COEF_SCALE),
        ));
    }
    let hresize = |y: usize| -> Vec<i32> {
        let row = src.row(y);
        let mut out = vec![0i32; out_w * cn];
        for dx in 0..out_w {
            let sx = xofs[dx];
            let (a0, a1) = alpha[dx];
            let sx1 = (sx + 1).min(src.width - 1);
            for c in 0..cn {
                out[dx * cn + c] =
                    i32::from(row[sx * cn + c]) * a0 + i32::from(row[sx1 * cn + c]) * a1;
            }
        }
        out
    };

    let width = out_w * cn;
    let mut dst = vec![0u8; out_w * out_h * cn];
    let mut cache: Option<(usize, Vec<i32>)> = None;
    for dy in 0..out_h {
        let fy = ((dy as f64 + 0.5) * scale_y - 0.5) as f32;
        let sy = fy.floor() as i64;
        let fy = fy - sy as f32;
        let b0 = cv_round_f32((1.0 - fy) * INTER_RESIZE_COEF_SCALE);
        let b1 = cv_round_f32(fy * INTER_RESIZE_COEF_SCALE);
        let y0 = sy.clamp(0, src.height as i64 - 1) as usize;
        let y1 = (sy + 1).clamp(0, src.height as i64 - 1) as usize;
        let r0 = match cache.take() {
            Some((y, row)) if y == y0 => row,
            _ => hresize(y0),
        };
        let r1 = if y1 == y0 { r0.clone() } else { hresize(y1) };
        let out = &mut dst[dy * width..(dy + 1) * width];
        for x in 0..width {
            // VResizeLinear<uchar, ...>: the SIMD kernel's 16-bit mul_hi and
            // rshr_pack_u<2>; the scalar tail uses the same expression.
            let p0 = ((r0[x] >> 4) * b0) >> 16;
            let p1 = ((r1[x] >> 4) * b1) >> 16;
            out[x] = ((p0 + p1 + 2) >> 2).clamp(0, 255) as u8;
        }
        cache = Some((y1, r1));
    }
    Mat::new(out_w, out_h, cn, dst)
}

/// `resizeAreaFast_` for an exact 2× downscale: rounded 2×2 mean.
fn resize_area_fast_2x(src: &Mat, out_w: usize, out_h: usize) -> Mat {
    let cn = src.channels;
    let mut dst = vec![0u8; out_w * out_h * cn];
    for dy in 0..out_h {
        let r0 = src.row(dy * 2);
        let r1 = src.row((dy * 2 + 1).min(src.height - 1));
        for dx in 0..out_w {
            for c in 0..cn {
                let i = dx * 2 * cn + c;
                let s = u32::from(r0[i])
                    + u32::from(r0[i + cn])
                    + u32::from(r1[i])
                    + u32::from(r1[i + cn]);
                dst[(dy * out_w + dx) * cn + c] = ((s + 2) >> 2) as u8;
            }
        }
    }
    Mat::new(out_w, out_h, cn, dst)
}

const INTER_BITS: u32 = 5;
const INTER_TAB_SIZE: i32 = 1 << INTER_BITS;
const AB_BITS: u32 = 10;
const AB_SCALE: f64 = (1 << AB_BITS) as f64;
const INTER_REMAP_COEF_BITS: u32 = 15;

/// `cv2.warpAffine(src, m, (out_w, out_h), borderValue=0)`: bilinear,
/// `BORDER_CONSTANT` with zeros; `m` maps source to destination.
pub fn warp_affine(src: &Mat, m: &[[f64; 3]; 2], out_w: usize, out_h: usize) -> Mat {
    // Invert the matrix exactly as `cv::warpAffine` does.
    let mut mm = [m[0][0], m[0][1], m[0][2], m[1][0], m[1][1], m[1][2]];
    let d = mm[0] * mm[4] - mm[1] * mm[3];
    let d = if d != 0.0 { 1.0 / d } else { 0.0 };
    let a11 = mm[4] * d;
    let a22 = mm[0] * d;
    mm[0] = a11;
    mm[1] *= -d;
    mm[3] *= -d;
    mm[4] = a22;
    let b1 = -mm[0] * mm[2] - mm[1] * mm[5];
    let b2 = -mm[3] * mm[2] - mm[4] * mm[5];
    mm[2] = b1;
    mm[5] = b2;

    let cn = src.channels;
    let round_delta = (AB_SCALE as i32) / INTER_TAB_SIZE / 2;
    let adelta: Vec<i32> = (0..out_w)
        .map(|x| cv_round(mm[0] * x as f64 * AB_SCALE))
        .collect();
    let bdelta: Vec<i32> = (0..out_w)
        .map(|x| cv_round(mm[3] * x as f64 * AB_SCALE))
        .collect();
    let (sw, sh) = (src.width as i32, src.height as i32);
    let pixel = |x: i32, y: i32, c: usize| -> i32 {
        if x >= 0 && y >= 0 && x < sw && y < sh {
            i32::from(src.data[(y as usize * src.width + x as usize) * cn + c])
        } else {
            0
        }
    };
    let mut dst = vec![0u8; out_w * out_h * cn];
    for y in 0..out_h {
        let x0 = cv_round((mm[1] * y as f64 + mm[2]) * AB_SCALE) + round_delta;
        let y0 = cv_round((mm[4] * y as f64 + mm[5]) * AB_SCALE) + round_delta;
        for x in 0..out_w {
            let xx = (x0 + adelta[x]) >> (AB_BITS - INTER_BITS);
            let yy = (y0 + bdelta[x]) >> (AB_BITS - INTER_BITS);
            let sx = xx >> INTER_BITS;
            let sy = yy >> INTER_BITS;
            let fx = (xx & (INTER_TAB_SIZE - 1)) as f32 / INTER_TAB_SIZE as f32;
            let fy = (yy & (INTER_TAB_SIZE - 1)) as f32 / INTER_TAB_SIZE as f32;
            // initInterTab2D: products of the 1-D linear taps, exact in
            // 1/1024 steps, so the fixed-point weights always sum to 32768.
            let scale = (1 << INTER_REMAP_COEF_BITS) as f32;
            let w = [
                cv_round_f32((1.0 - fy) * (1.0 - fx) * scale),
                cv_round_f32((1.0 - fy) * fx * scale),
                cv_round_f32(fy * (1.0 - fx) * scale),
                cv_round_f32(fy * fx * scale),
            ];
            let out = &mut dst[(y * out_w + x) * cn..][..cn];
            if sx >= sw || sx + 1 < 0 || sy >= sh || sy + 1 < 0 {
                out.fill(0);
                continue;
            }
            for (c, o) in out.iter_mut().enumerate() {
                let v = pixel(sx, sy, c) * w[0]
                    + pixel(sx + 1, sy, c) * w[1]
                    + pixel(sx, sy + 1, c) * w[2]
                    + pixel(sx + 1, sy + 1, c) * w[3];
                *o = ((v + (1 << (INTER_REMAP_COEF_BITS - 1))) >> INTER_REMAP_COEF_BITS)
                    .clamp(0, 255) as u8;
            }
        }
    }
    Mat::new(out_w, out_h, cn, dst)
}

/// `cv2.copyMakeBorder(src, top, bottom, left, right, BORDER_CONSTANT, value)`.
pub fn copy_make_border(
    src: &Mat,
    top: usize,
    bottom: usize,
    left: usize,
    right: usize,
    value: &[u8],
) -> Mat {
    let cn = src.channels;
    assert_eq!(value.len(), cn, "border value per channel");
    let (w, h) = (src.width + left + right, src.height + top + bottom);
    let mut data = Vec::with_capacity(w * h * cn);
    for _ in 0..w * h {
        data.extend_from_slice(value);
    }
    for y in 0..src.height {
        let start = ((y + top) * w + left) * cn;
        data[start..start + src.width * cn].copy_from_slice(src.row(y));
    }
    Mat::new(w, h, cn, data)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pattern image of the reference script (no RNG, so both sides can
    /// build it): `(x*7 + y*13 + c*29 + (x*y)%17 + (x*x)%23) % 256`.
    fn pattern(w: usize, h: usize) -> Mat {
        let mut data = Vec::with_capacity(w * h * 3);
        for y in 0..h {
            for x in 0..w {
                for c in 0..3 {
                    data.push(
                        ((x * 7 + y * 13 + c * 29 + (x * y) % 17 + (x * x) % 23) % 256) as u8,
                    );
                }
            }
        }
        Mat::new(w, h, 3, data)
    }

    fn sha(m: &Mat) -> String {
        use sha2::{Digest, Sha256};
        Sha256::digest(&m.data)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    /// SHA-256 of OpenCV 4.11.0 (opencv-python, x86-64) outputs.
    #[test]
    fn matches_opencv() {
        let src = pattern(131, 97);
        for (w, h, want) in [
            (
                65,
                48,
                "ce31d0101a567603d25a9b8df564497a362e2a8151b7ab47d5a8db656afd7060",
            ),
            (
                200,
                150,
                "8c71a5135d24f26caefe843b2f47f6bb9502b8c8610536730c4079863a42db15",
            ),
            (
                131,
                60,
                "27d824138937aad5790fa050866639280c64c1d335a2d3dd631df7a08573d5ff",
            ),
            (
                262,
                194,
                "d390ab9714103b983195c174fec5d211866c4f072b53e655fdff78601f37ab96",
            ),
            (
                66,
                49,
                "4a051a838ddf6c7ca07da909a21f4890fac243bd318c1313d497623abcb7f629",
            ),
            (
                40,
                97,
                "f5ca710739e66f2a1e264496db6b71ad57bcd9f2058946f8e6d6669acfa3e82a",
            ),
        ] {
            assert_eq!(sha(&resize_linear(&src, w, h)), want, "resize {w}x{h}");
        }
        assert_eq!(
            sha(&resize_linear(&pattern(130, 96), 65, 48)),
            "31a4eb088cbe99e1ccc648a852716f217fa3ce08b687b234a489b3244aa64101",
            "exact 2x (INTER_AREA path)"
        );
        for (m, want) in [
            (
                [[0.9, -0.2, 10.3], [0.25, 0.85, -5.7]],
                "ab828c998629d639076d2858dcdf5c26fb0c47e4f65e0172cfc5e15378d0ef30",
            ),
            (
                [[1.7, 0.4, -60.123], [-0.4, 1.7, -20.5]],
                "7ed6de6a45e7c0d40b251e89a906f0b4bc19d3ffd3f10a423441f7fa9e7f0d8f",
            ),
            (
                [[0.31234, 0.05, 3.0], [-0.05, 0.31234, 1.0]],
                "bc8a583d4cf09caee3fa11bb89a87d188cff6e1270dce7cec5cf6cdbe5020f4c",
            ),
        ] {
            assert_eq!(sha(&warp_affine(&src, &m, 112, 112)), want, "warp {m:?}");
        }
        assert_eq!(
            sha(&copy_make_border(
                &pattern(13, 7),
                2,
                2,
                3,
                3,
                &[114, 114, 114]
            )),
            "dadd8c39519801609acb80f1cc4827f07883309a20aa5c441914f44fad0368c9"
        );
    }
}
