//! §10.2 blur row (P2-8): `_laplacian_score` on the reference RGB frames
//! (`out/frames/`, `score_frame_rgb`) and on the saved decode-resolution
//! gray planes (`out/blur/gray/*.npy`, `score_gray`). §5.8 allows 1 %
//! relative difference; the port is expected to be exact.
//!
//! `cargo test -p parity --test blur -- --ignored`.

use std::collections::BTreeMap;

use ndarray::Array2;
use ndarray_npy::read_npy;
use omoide_ml::blur::laplacian_score;
use omoide_ml::cv::Mat;
use parity::fixtures_dir;
use serde::Deserialize;

#[derive(Deserialize)]
struct Row {
    score_gray: f64,
    score_frame_rgb: f64,
}

#[test]
#[ignore = "reads the fixture frames; run with --ignored"]
fn blur_matches_python() {
    let Some(root) = fixtures_dir() else { return };
    let want: BTreeMap<String, Row> =
        serde_json::from_str(&std::fs::read_to_string(root.join("out/blur/blur.json")).unwrap())
            .unwrap();
    let (mut rgb_max, mut rgb_exact, mut gray_max, mut gray_n, mut gray_exact) =
        (0f64, 0usize, 0f64, 0usize, 0usize);
    let mut worst = Vec::new();
    for (id, row) in &want {
        let img = image::open(root.join("out/frames").join(format!("{id}.png")))
            .unwrap()
            .to_rgb8();
        let got = f64::from(laplacian_score(&Mat::from_rgb(&img)));
        let rel = (got - row.score_frame_rgb).abs() / row.score_frame_rgb.abs().max(1e-9);
        rgb_exact += usize::from(got == row.score_frame_rgb);
        if rel > 0.0 {
            worst.push((rel, id.clone()));
        }
        rgb_max = rgb_max.max(rel);

        let npy = root.join("out/blur/gray").join(format!("{id}.npy"));
        if npy.is_file() {
            let gray: Array2<u8> = read_npy(npy).unwrap();
            let (h, w) = gray.dim();
            let mat = Mat::new(w, h, 1, gray.iter().copied().collect());
            let got = f64::from(laplacian_score(&mat));
            gray_max = gray_max.max((got - row.score_gray).abs() / row.score_gray.abs().max(1e-9));
            gray_exact += usize::from(got == row.score_gray);
            gray_n += 1;
        }
    }
    worst.sort_by(|a, b| b.0.total_cmp(&a.0));
    println!(
        "blur RGB frames: {} images, exact {rgb_exact}, max rel diff {rgb_max:.2e}, worst {:?}",
        want.len(),
        &worst[..worst.len().min(5)]
    );
    println!("blur gray planes: {gray_n} images, exact {gray_exact}, max rel diff {gray_max:.2e}");
    assert!(rgb_max <= 0.01 && gray_max <= 0.01);
}
