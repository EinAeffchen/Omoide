//! `insightface.utils.face_align.norm_crop`: similarity transform from the
//! five detector keypoints to the ArcFace template (skimage's Umeyama
//! estimate), then `cv2.warpAffine` to 112×112.

use nalgebra::Matrix2;

use crate::cv::{Mat, warp_affine};

/// `arcface_dst` for 112×112 crops.
pub const ARCFACE_DST: [[f32; 2]; 5] = [
    [38.2946, 51.6963],
    [73.5318, 51.5014],
    [56.0252, 71.7366],
    [41.5493, 92.3655],
    [70.7299, 92.2041],
];

/// `estimate_norm(lmk, image_size)`: the 2×3 source→crop matrix, or `None`
/// when skimage would return NaNs (degenerate keypoints).
pub fn estimate_norm(lmk: &[[f32; 2]; 5], image_size: usize) -> Option<[[f64; 3]; 2]> {
    let (ratio, diff_x) = if image_size.is_multiple_of(112) {
        (image_size as f32 / 112.0, 0.0)
    } else {
        (image_size as f32 / 128.0, 8.0 * (image_size as f32 / 128.0))
    };
    let dst: [[f32; 2]; 5] = std::array::from_fn(|i| {
        [
            ARCFACE_DST[i][0] * ratio + diff_x,
            ARCFACE_DST[i][1] * ratio,
        ]
    });
    umeyama(lmk, &dst)
}

/// skimage 0.26 `_umeyama(src, dst, estimate_scale=True)` on float32 input:
/// means, demeaning, `A` and the variances stay in float32 as numpy computes
/// them; the SVD runs in float64 here (numpy's float32 LAPACK call differs in
/// the last bits, below `warpAffine`'s 1/1024 px coordinate precision).
pub fn umeyama(src: &[[f32; 2]; 5], dst: &[[f32; 2]; 5]) -> Option<[[f64; 3]; 2]> {
    let n = src.len() as f32;
    let mean = |pts: &[[f32; 2]; 5]| -> [f32; 2] {
        let mut sum = [0f32; 2];
        for p in pts {
            sum[0] += p[0];
            sum[1] += p[1];
        }
        [sum[0] / n, sum[1] / n]
    };
    let (src_mean, dst_mean) = (mean(src), mean(dst));
    let src_d: Vec<[f32; 2]> = src
        .iter()
        .map(|p| [p[0] - src_mean[0], p[1] - src_mean[1]])
        .collect();
    let dst_d: Vec<[f32; 2]> = dst
        .iter()
        .map(|p| [p[0] - dst_mean[0], p[1] - dst_mean[1]])
        .collect();
    // A = dst_demean.T @ src_demean / num
    let mut a = [[0f32; 2]; 2];
    for (s, d) in src_d.iter().zip(&dst_d) {
        for r in 0..2 {
            for c in 0..2 {
                a[r][c] += d[r] * s[c];
            }
        }
    }
    let a = Matrix2::new(
        f64::from(a[0][0] / n),
        f64::from(a[0][1] / n),
        f64::from(a[1][0] / n),
        f64::from(a[1][1] / n),
    );
    let mut d = [1.0f64, 1.0];
    if a.determinant() < 0.0 {
        d[1] = -1.0;
    }
    let svd = a.svd(true, true);
    let (u, v) = (svd.u?, svd.v_t?);
    // nalgebra doesn't sort singular values; numpy returns them descending.
    let (u, s, v) = if svd.singular_values[0] >= svd.singular_values[1] {
        (u, [svd.singular_values[0], svd.singular_values[1]], v)
    } else {
        (
            Matrix2::new(u[(0, 1)], u[(0, 0)], u[(1, 1)], u[(1, 0)]),
            [svd.singular_values[1], svd.singular_values[0]],
            Matrix2::new(v[(1, 0)], v[(1, 1)], v[(0, 0)], v[(0, 1)]),
        )
    };
    let tol = s[0] * 2.0 * f64::EPSILON;
    let rank = s.iter().filter(|&&x| x > tol).count();
    let rot = match rank {
        0 => return None,
        1 => {
            if u.determinant() * v.determinant() > 0.0 {
                u * v
            } else {
                u * Matrix2::new(d[0], 0.0, 0.0, -1.0) * v
            }
        }
        _ => u * Matrix2::new(d[0], 0.0, 0.0, d[1]) * v,
    };
    // np.var(axis=0) in float32, summed; `1.0 / float32` stays float32.
    let var_sum: f32 = (0..2)
        .map(|c| src_d.iter().map(|p| p[c] * p[c]).sum::<f32>() / n)
        .sum();
    let scale = f64::from(1.0f32 / var_sum) * (s[0] * d[0] + s[1] * d[1]);
    let sm = [f64::from(src_mean[0]), f64::from(src_mean[1])];
    let t = [
        f64::from(dst_mean[0]) - scale * (rot[(0, 0)] * sm[0] + rot[(0, 1)] * sm[1]),
        f64::from(dst_mean[1]) - scale * (rot[(1, 0)] * sm[0] + rot[(1, 1)] * sm[1]),
    ];
    let m = [
        [rot[(0, 0)] * scale, rot[(0, 1)] * scale, t[0]],
        [rot[(1, 0)] * scale, rot[(1, 1)] * scale, t[1]],
    ];
    m.iter().flatten().all(|v| v.is_finite()).then_some(m)
}

/// `norm_crop(img, landmark, image_size)`; degenerate keypoints give a black
/// crop (Python would warp with a NaN matrix).
pub fn norm_crop(img: &Mat, kps: &[[f32; 2]; 5], image_size: usize) -> Mat {
    match estimate_norm(kps, image_size) {
        Some(m) => warp_affine(img, &m, image_size, image_size),
        None => Mat::zeros(image_size, image_size, img.channels),
    }
}
