//! Ports of the OpenCV 4.11 routines Omoide calls on 8-bit interleaved
//! images: for the face pipeline `cv2.resize` (default `INTER_LINEAR`),
//! `cv2.warpAffine` (bilinear, constant border) and `cv2.copyMakeBorder`
//! (constant); for the blur score `INTER_AREA` resizing, `COLOR_RGB2GRAY`,
//! CLAHE, the Laplacian and numpy's float32 `var`.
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

/// `cv2.resize(src, (out_w, out_h), interpolation=cv2.INTER_AREA)` for a
/// downscale (`resizeAreaFast_` for integer factors, else `resizeArea_` with
/// float weights from `computeResizeAreaTab`). Upscaling is not needed by
/// Omoide and falls back to [`resize_linear`] like OpenCV.
pub fn resize_area(src: &Mat, out_w: usize, out_h: usize) -> Mat {
    if out_w == src.width && out_h == src.height {
        return src.clone();
    }
    let scale_x = 1.0 / (out_w as f64 / src.width as f64);
    let scale_y = 1.0 / (out_h as f64 / src.height as f64);
    if scale_x < 1.0 || scale_y < 1.0 {
        return resize_linear(src, out_w, out_h);
    }
    let iscale_x = cv_round(scale_x);
    let iscale_y = cv_round(scale_y);
    if (scale_x - f64::from(iscale_x)).abs() < f64::EPSILON
        && (scale_y - f64::from(iscale_y)).abs() < f64::EPSILON
    {
        return resize_area_fast(src, out_w, out_h, iscale_x as usize, iscale_y as usize);
    }
    let cn = src.channels;
    let xtab = area_tab(src.width, out_w, scale_x);
    let ytab = area_tab(src.height, out_h, scale_y);
    let width = out_w * cn;
    let mut dst = vec![0u8; out_h * width];
    let mut buf = vec![0f32; width];
    let mut sum = vec![0f32; width];
    let mut prev_dy = ytab[0].0;
    let flush = |dst: &mut [u8], dy: usize, sum: &[f32]| {
        clip_area_row(sum, &mut dst[dy * width..(dy + 1) * width]);
    };
    for &(dy, sy, beta) in &ytab {
        let row = src.row(sy);
        buf.fill(0.0);
        if cn == 3 {
            // The processing frames are RGB. Keep the same per-channel
            // accumulation order while removing the dynamic channel loop and
            // its per-channel bounds checks from every horizontal contribution.
            for &(dx, sx, alpha) in &xtab {
                let pixel = &row[sx * 3..][..3];
                let dest = &mut buf[dx * 3..][..3];
                dest[0] += f32::from(pixel[0]) * alpha;
                dest[1] += f32::from(pixel[1]) * alpha;
                dest[2] += f32::from(pixel[2]) * alpha;
            }
        } else {
            for &(dx, sx, alpha) in &xtab {
                for c in 0..cn {
                    buf[dx * cn + c] += f32::from(row[sx * cn + c]) * alpha;
                }
            }
        }
        if dy != prev_dy {
            flush(&mut dst, prev_dy, &sum);
            for (s, b) in sum.iter_mut().zip(&buf) {
                *s = beta * b;
            }
            prev_dy = dy;
        } else {
            for (s, b) in sum.iter_mut().zip(&buf) {
                *s += beta * b;
            }
        }
    }
    flush(&mut dst, prev_dy, &sum);
    Mat::new(out_w, out_h, cn, dst)
}

/// Round the completed float row with cvRound's ties-to-even and saturate.
/// Explicit vector rounding avoids a scalar software round for every channel
/// on baseline x86-64, without depending on the caller's FP rounding mode.
#[allow(unsafe_code)] // Runtime-dispatched, bounds-checked SIMD call only.
fn clip_area_row(src: &[f32], dst: &mut [u8]) {
    assert_eq!(src.len(), dst.len());
    #[cfg(target_arch = "x86_64")]
    if std::arch::is_x86_feature_detected!("sse4.1") {
        // SAFETY: runtime feature detection; equal lengths checked above.
        unsafe { clip_area_row_sse41(src, dst) };
        return;
    }
    for (d, &s) in dst.iter_mut().zip(src) {
        *d = cv_round_f32(s).clamp(0, 255) as u8;
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse4.1")]
#[allow(unsafe_code)] // Four-float loads from exact chunks, no pointer writes.
unsafe fn clip_area_row_sse41(src: &[f32], dst: &mut [u8]) {
    use std::arch::x86_64::*;
    let mut written = 0;
    for (values, output) in src
        .as_chunks::<4>()
        .0
        .iter()
        .zip(dst.as_chunks_mut::<4>().0)
    {
        // SAFETY: values has exactly four f32s; loadu needs no alignment.
        let v = unsafe { _mm_loadu_ps(values.as_ptr()) };
        // Clamp before conversion: includes Rust's NaN -> 0 and finite/infinite
        // overflow saturation, as well as the ordinary 0..255 resize range.
        let v = _mm_min_ps(_mm_max_ps(v, _mm_setzero_ps()), _mm_set1_ps(255.0));
        let rounded = _mm_round_ps::<{ _MM_FROUND_TO_NEAREST_INT | _MM_FROUND_NO_EXC }>(v);
        let ints = _mm_cvttps_epi32(rounded);
        let shorts = _mm_packs_epi32(ints, ints);
        let bytes = _mm_packus_epi16(shorts, shorts);
        output.copy_from_slice(&_mm_cvtsi128_si32(bytes).to_ne_bytes());
        written += 4;
    }
    for (d, &s) in dst[written..].iter_mut().zip(&src[written..]) {
        *d = cv_round_f32(s).clamp(0, 255) as u8;
    }
}

/// `computeResizeAreaTab`: `(dst index, src index, weight)` triples.
fn area_tab(ssize: usize, dsize: usize, scale: f64) -> Vec<(usize, usize, f32)> {
    let mut tab = Vec::with_capacity(ssize * 2);
    for dx in 0..dsize {
        let fsx1 = dx as f64 * scale;
        let fsx2 = fsx1 + scale;
        let cell_width = scale.min(ssize as f64 - fsx1);
        let sx2 = (fsx2.floor() as i64).min(ssize as i64 - 1);
        let sx1 = (fsx1.ceil() as i64).min(sx2);
        if sx1 as f64 - fsx1 > 1e-3 {
            tab.push((
                dx,
                (sx1 - 1) as usize,
                ((sx1 as f64 - fsx1) / cell_width) as f32,
            ));
        }
        for sx in sx1..sx2 {
            tab.push((dx, sx as usize, (1.0 / cell_width) as f32));
        }
        if fsx2 - sx2 as f64 > 1e-3 {
            tab.push((
                dx,
                sx2 as usize,
                ((fsx2 - sx2 as f64).min(1.0).min(cell_width) / cell_width) as f32,
            ));
        }
    }
    tab
}

/// `resizeAreaFast_`: the 2×2 case goes through `ResizeAreaFastVec`
/// (`(sum + 2) >> 2`), other integer factors through `saturate_cast(sum *
/// (1.f / area))`.
fn resize_area_fast(src: &Mat, out_w: usize, out_h: usize, sx: usize, sy: usize) -> Mat {
    let cn = src.channels;
    if sx == 2 && sy == 2 && matches!(cn, 1 | 3 | 4) {
        return resize_area_fast_2x(src, out_w, out_h);
    }
    let scale = 1.0f32 / (sx * sy) as f32;
    let mut dst = vec![0u8; out_w * out_h * cn];
    for dy in 0..out_h {
        if (dy + 1) * sy > src.height {
            continue; // OpenCV's partial-block rows; not reached for exact factors
        }
        for dx in 0..out_w {
            for c in 0..cn {
                let mut total = 0i32;
                for yy in 0..sy {
                    let row = src.row(dy * sy + yy);
                    for xx in 0..sx {
                        total += i32::from(row[(dx * sx + xx) * cn + c]);
                    }
                }
                dst[(dy * out_w + dx) * cn + c] =
                    cv_round_f32(total as f32 * scale).clamp(0, 255) as u8;
            }
        }
    }
    Mat::new(out_w, out_h, cn, dst)
}

/// `cv2.cvtColor(src, cv2.COLOR_RGB2GRAY)`: `RGB2Gray<uchar>` uses the
/// 15-bit coefficients (`gray_shift`: `R*9798 + G*19235 + B*3735`, rounded),
/// not the 14-bit YUV ones.
pub fn cvt_rgb2gray(src: &Mat) -> Mat {
    assert_eq!(src.channels, 3, "RGB input");
    let data = src
        .data
        .as_chunks::<3>()
        .0
        .iter()
        .map(|p| {
            ((u32::from(p[0]) * 9798
                + u32::from(p[1]) * 19235
                + u32::from(p[2]) * 3735
                + (1 << 14))
                >> 15) as u8
        })
        .collect();
    Mat::new(src.width, src.height, 1, data)
}

/// OpenCV's `borderInterpolate` for `BORDER_REFLECT_101`.
fn reflect101(p: i64, len: usize) -> usize {
    let len = len as i64;
    if len == 1 {
        return 0;
    }
    let mut p = p;
    while p < 0 || p >= len {
        p = if p < 0 { -p } else { 2 * (len - 1) - p };
    }
    p as usize
}

/// `cv2.createCLAHE(clipLimit, (tiles, tiles)).apply(gray)` (`clahe.cpp`,
/// 8-bit): per-tile clipped histograms with OpenCV's residual
/// redistribution, `saturate_cast(cdf * 255/area)` LUTs, and float bilinear
/// interpolation between the four neighbouring tile LUTs. Sizes that don't
/// divide into the grid are padded with `BORDER_REFLECT_101` for the LUTs
/// (by a full tile column/row when only the other axis is uneven).
pub fn clahe(src: &Mat, clip_limit: f64, tiles: usize) -> Mat {
    assert_eq!(src.channels, 1, "gray input");
    const HIST: usize = 256;
    let (w, h) = (src.width, src.height);
    let (ext_w, ext_h) = if w % tiles == 0 && h % tiles == 0 {
        (w, h)
    } else {
        (w + tiles - w % tiles, h + tiles - h % tiles)
    };
    let pixel = |x: usize, y: usize| -> u8 {
        let (x, y) = if x < w && y < h {
            (x, y)
        } else {
            (reflect101(x as i64, w), reflect101(y as i64, h))
        };
        src.data[y * w + x]
    };
    let (tw, th) = (ext_w / tiles, ext_h / tiles);
    let area = tw * th;
    let lut_scale = (HIST - 1) as f32 / area as f32;
    let clip = if clip_limit > 0.0 {
        ((clip_limit * area as f64 / HIST as f64) as i32).max(1)
    } else {
        0
    };
    let mut lut = vec![0u8; tiles * tiles * HIST];
    for ty in 0..tiles {
        for tx in 0..tiles {
            let mut hist = [0i32; HIST];
            for y in ty * th..(ty + 1) * th {
                for x in tx * tw..(tx + 1) * tw {
                    hist[usize::from(pixel(x, y))] += 1;
                }
            }
            if clip > 0 {
                let mut clipped = 0;
                for v in &mut hist {
                    if *v > clip {
                        clipped += *v - clip;
                        *v = clip;
                    }
                }
                let batch = clipped / HIST as i32;
                let mut residual = clipped - batch * HIST as i32;
                for v in &mut hist {
                    *v += batch;
                }
                if residual != 0 {
                    let step = (HIST / residual as usize).max(1);
                    let mut i = 0;
                    while i < HIST && residual > 0 {
                        hist[i] += 1;
                        i += step;
                        residual -= 1;
                    }
                }
            }
            let out = &mut lut[(ty * tiles + tx) * HIST..][..HIST];
            let mut sum = 0i32;
            for (o, v) in out.iter_mut().zip(hist) {
                sum += v;
                *o = cv_round_f32(sum as f32 * lut_scale).clamp(0, 255) as u8;
            }
        }
    }
    let inv_tw = 1.0f32 / tw as f32;
    let inv_th = 1.0f32 / th as f32;
    let xs: Vec<(usize, usize, f32, f32)> = (0..w)
        .map(|x| {
            let txf = x as f32 * inv_tw - 0.5;
            let tx1 = txf.floor() as i64;
            let xa = txf - tx1 as f32;
            let i1 = tx1.max(0) as usize;
            let i2 = ((tx1 + 1) as usize).min(tiles - 1);
            (i1 * HIST, i2 * HIST, xa, 1.0 - xa)
        })
        .collect();
    let mut dst = vec![0u8; w * h];
    for y in 0..h {
        let tyf = y as f32 * inv_th - 0.5;
        let ty1 = tyf.floor() as i64;
        let ya = tyf - ty1 as f32;
        let ya1 = 1.0 - ya;
        let p1 = &lut[ty1.max(0) as usize * tiles * HIST..];
        let p2 = &lut[((ty1 + 1) as usize).min(tiles - 1) * tiles * HIST..];
        for x in 0..w {
            let v = usize::from(src.data[y * w + x]);
            let (i1, i2, xa, xa1) = xs[x];
            let res = (f32::from(p1[i1 + v]) * xa1 + f32::from(p1[i2 + v]) * xa) * ya1
                + (f32::from(p2[i1 + v]) * xa1 + f32::from(p2[i2 + v]) * xa) * ya;
            dst[y * w + x] = cv_round_f32(res).clamp(0, 255) as u8;
        }
    }
    Mat::new(w, h, 1, dst)
}

/// `cv2.Laplacian(gray, cv2.CV_32F)` (ksize 1: `[[0,1,0],[1,-4,1],[0,1,0]]`,
/// `BORDER_REFLECT_101`). The values are small integers, exact in `f32`.
pub fn laplacian(src: &Mat) -> Vec<f32> {
    assert_eq!(src.channels, 1, "gray input");
    let (w, h) = (src.width, src.height);
    let at = |x: i64, y: i64| i32::from(src.data[reflect101(y, h) * w + reflect101(x, w)]);
    let mut out = Vec::with_capacity(w * h);
    for y in 0..h as i64 {
        for x in 0..w as i64 {
            let v = at(x, y - 1) + at(x - 1, y) - 4 * at(x, y) + at(x + 1, y) + at(x, y + 1);
            out.push(v as f32);
        }
    }
    out
}

/// numpy's `add.reduce` for float arrays (`@TYPE@_pairwise_sum`: blocks of
/// ≤ 128 with eight accumulators, split at a multiple of 8 above that).
fn np_pairwise_sum<T>(a: &[T]) -> T
where
    T: Copy + std::ops::Add<Output = T> + std::ops::Neg<Output = T> + From<u8>,
{
    let n = a.len();
    if n < 8 {
        // numpy starts from -0.0 here, so an all-(-0.0) sum stays -0.0.
        return a.iter().fold(-T::from(0), |acc, v| acc + *v);
    }
    if n <= 128 {
        let mut r: [T; 8] = std::array::from_fn(|j| a[j]);
        let end = n - n % 8;
        let mut i = 8;
        while i < end {
            for j in 0..8 {
                r[j] = r[j] + a[i + j];
            }
            i += 8;
        }
        let mut res = ((r[0] + r[1]) + (r[2] + r[3])) + ((r[4] + r[5]) + (r[6] + r[7]));
        for v in &a[end..] {
            res = res + *v;
        }
        return res;
    }
    let mut n2 = n / 2;
    n2 -= n2 % 8;
    np_pairwise_sum(&a[..n2]) + np_pairwise_sum(&a[n2..])
}

/// numpy's float64 `add.reduce` (`np.sum`, `np.mean`'s numerator).
pub fn np_pairwise_sum_f64(a: &[f64]) -> f64 {
    np_pairwise_sum(a)
}

/// numpy's float32 `add.reduce`.
pub fn np_pairwise_sum_f32(a: &[f32]) -> f32 {
    np_pairwise_sum(a)
}

/// `arr.var()` of a float32 array (numpy `_var`, all in float32).
pub fn np_var_f32(a: &[f32]) -> f32 {
    let n = a.len() as f32;
    let mean = np_pairwise_sum(a) / n;
    let sq: Vec<f32> = a.iter().map(|v| (v - mean) * (v - mean)).collect();
    np_pairwise_sum(&sq) / n
}

/// `arr.var()` of a float64 array, e.g. `cv2.Laplacian(gray, cv2.CV_64F)`
/// (the face sharpness filter).
pub fn np_var_f64(a: &[f64]) -> f64 {
    let n = a.len() as f64;
    let mean = np_pairwise_sum(a) / n;
    let sq: Vec<f64> = a.iter().map(|v| (v - mean) * (v - mean)).collect();
    np_pairwise_sum(&sq) / n
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn area_row_rounds_ties_and_saturates_for_every_tail_length() {
        let values = [
            f32::NAN,
            f32::NEG_INFINITY,
            -1.5,
            -0.5,
            0.0,
            0.5,
            1.5,
            2.5,
            127.5,
            128.5,
            254.5,
            255.5,
            f32::INFINITY,
            f32::MAX,
        ];
        let expected = [0, 0, 0, 0, 0, 0, 2, 2, 128, 128, 254, 255, 255, 255];
        for count in 0..=values.len() {
            let mut output = vec![0; count];
            clip_area_row(&values[..count], &mut output);
            assert_eq!(output, expected[..count]);
        }
    }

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

    #[test]
    fn blur_primitives_match_opencv() {
        fn gray_pattern(w: usize, h: usize) -> Mat {
            let p = pattern(w, h);
            Mat::new(w, h, 1, p.data.iter().step_by(3).copied().collect())
        }
        let src = pattern(131, 97);
        for (w, h, want) in [
            (
                65,
                48,
                "30baeac63e0da89c7b2669b0f7987432bb62762265887471c9903218951ea69d",
            ),
            (
                40,
                30,
                "7cf776220d89bf4aff6204f415b323e497204ce2aff81a80b7df9568b6f92b59",
            ),
            (
                100,
                97,
                "7c269a210641c294c3248c8d2835443219d5e4628f232e5269690e67171155bc",
            ),
            (
                43,
                32,
                "5e733077db2befa6db4beb6494410240bf429f52f6ce92d2c08ce20303df773c",
            ),
            (
                131,
                33,
                "36d5af55ea68316685c7cac69200461f2af58e8130c0814f3df31630bd8119cd",
            ),
        ] {
            assert_eq!(sha(&resize_area(&src, w, h)), want, "area rgb {w}x{h}");
        }
        let g = gray_pattern(131, 97);
        for (w, h, want) in [
            (
                65,
                48,
                "08ac29f392ad67f8f8eb21780ecc8da8514b89b7fc0cbebb82c0a757011fe5cf",
            ),
            (
                40,
                30,
                "60fa7e1441494ad61afca106b0ea71a208cfa19824bdcaa424df2bc781e5099f",
            ),
            (
                43,
                32,
                "f5b5b73f21a2c007730cbba00590e269bcc8c37da1651f4e4169eea5001dba11",
            ),
        ] {
            assert_eq!(sha(&resize_area(&g, w, h)), want, "area gray {w}x{h}");
        }
        assert_eq!(
            sha(&resize_area(&pattern(129, 96), 43, 32)),
            "5be5d482b4ea1ea749f6394ca0ab22564bf7f6889b6d9710430bce1f0698acf7",
            "area fast x3"
        );
        assert_eq!(
            sha(&resize_area(&gray_pattern(130, 96), 65, 48)),
            "d650d5c076e377c2eec5708bd4fd6b037841c0b3179cd393b75dad6d3d816d1b",
            "area fast x2"
        );
        assert_eq!(
            sha(&cvt_rgb2gray(&src)),
            "7b706be5a4e1076550d0dcb903e482c4e10c5b1ee20771fc2914c055dab3d688"
        );
        // A pattern that hits rounding boundaries where the 14-bit YUV
        // coefficients would differ (15 pixels).
        let rgb = Mat::new(
            64,
            64,
            3,
            (0..64)
                .flat_map(|y| {
                    (0..64).flat_map(move |x| {
                        [(x * 4) % 256, (y * 4 + 85) % 256, (x * y + 2) % 256].map(|v| v as u8)
                    })
                })
                .collect(),
        );
        assert_eq!(
            sha(&cvt_rgb2gray(&rgb)),
            "68bb918891364a781753464851c150ef7a19be8043d9495d88def702993b3496"
        );
        for (w, h, want) in [
            (
                131,
                97,
                "c381f15f2de0d7aa9e9759313c50f1c06e068d9efa1d5db7304d48928f90566c",
            ),
            (
                128,
                96,
                "f2a8406f7b414a7531c33d300e0478d1a3877e07f6ec2c944b79211bedeb0f8f",
            ),
            (
                128,
                97,
                "8a122da974f22a2963d0a1c190545658ae48e411940007b4fc3339f9690b08c5",
            ),
            (
                50,
                40,
                "b354040731e92af28eeddf1af0149b1f3b37171d6055522734690d00becf27e0",
            ),
        ] {
            assert_eq!(
                sha(&clahe(&gray_pattern(w, h), 2.0, 8)),
                want,
                "clahe {w}x{h}"
            );
        }
        // ((x//3 + y//5) % 40 + 100): flat runs, so clipping redistributes.
        let smooth = Mat::new(
            120,
            100,
            1,
            (0..100)
                .flat_map(|y| (0..120).map(move |x| ((x / 3 + y / 5) % 40 + 100) as u8))
                .collect(),
        );
        let eq = clahe(&smooth, 2.0, 8);
        assert_eq!(
            sha(&eq),
            "27084deba5af1f33b0be0177ede4eb70e3f08148200f52b9571d7fe0667fb9a6"
        );
        assert_eq!(np_var_f32(&laplacian(&eq)), 109.221_92_f32);
        let lap = laplacian(&g);
        let bytes: Vec<u8> = lap.iter().flat_map(|v| v.to_le_bytes()).collect();
        assert_eq!(
            sha(&Mat::new(bytes.len(), 1, 1, bytes)),
            "7d0425f29e24941d10b9f95915f52305717cca5910610ccf5033f4b0d1d68f81"
        );
        assert_eq!(np_var_f32(&lap), 22235.408_f32);
        let lap64: Vec<f64> = lap.iter().map(|v| f64::from(*v)).collect();
        assert_eq!(np_var_f64(&lap64), 22_235.407_902_684_08);
    }
}
