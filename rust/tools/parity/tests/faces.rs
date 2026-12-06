//! §10.2 face rows (P2-2, P2-3): SCRFD detections (buffalo_l det_10g and
//! buffalo_s det_500m), norm_crop alignment, ArcFace features with flip-TTA,
//! frontality, and `FaceProcessor`'s padded-retry/merge flow against
//! `fixtures/out/faces/<detector>/faces.json` (CPU execution provider).
//!
//! `cargo test -p parity --test faces -- --ignored`. Models come from the
//! shared model cache (see [`parity::models_dir`]).

use std::collections::BTreeMap;
use std::path::Path;

use ndarray::Array3;
use ndarray_npy::read_npy;
use omoide_ml::cv::Mat;
use omoide_ml::faces::{self, Face, FaceAnalyzer, align};
use parity::{cosine, fixtures_dir, models_dir};
use serde::Deserialize;

#[derive(Deserialize)]
struct FacesFixture {
    det_thresh: f32,
    recognizer: Recognizer,
    results: BTreeMap<String, FrameResult>,
}

#[derive(Deserialize)]
struct Recognizer {
    input_mean: f32,
    input_std: f32,
}

#[derive(Deserialize)]
struct FrameResult {
    raw_detection: RawDetection,
    per_face: Vec<PerFace>,
    padded_retry_used: bool,
    processed: Vec<Processed>,
}

#[derive(Deserialize)]
struct RawDetection {
    bboxes: Vec<[f32; 4]>,
    scores: Vec<f32>,
    kps: Vec<[[f32; 2]; 5]>,
}

#[derive(Deserialize)]
struct PerFace {
    feat: Vec<f32>,
    feat_flip: Vec<f32>,
    #[serde(rename = "final")]
    final_: Vec<f32>,
    frontality: Option<f64>,
}

#[derive(Deserialize)]
struct Processed {
    bbox_xyxy: [f32; 4],
    det_score: f32,
    frontality: Option<f64>,
    crop_shape: [usize; 2],
    embedding_normalized: Vec<f32>,
}

fn frame(root: &Path, id: &str) -> Mat {
    let img = image::open(root.join("out/frames").join(format!("{id}.png")))
        .unwrap_or_else(|e| panic!("frame {id}: {e}"))
        .to_rgb8();
    Mat::from_rgb(&img)
}

fn max_kps_dist(a: &[[f32; 2]; 5], b: &[[f32; 2]; 5]) -> f32 {
    a.iter()
        .zip(b)
        .map(|(p, q)| ((p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2)).sqrt())
        .fold(0.0, f32::max)
}

/// IoU with the +1 convention of SCRFD's NMS.
fn box_iou(a: &[f32; 4], b: &[f32; 4]) -> f32 {
    let w = (a[2].min(b[2]) - a[0].max(b[0])).max(0.0);
    let h = (a[3].min(b[3]) - a[1].max(b[1])).max(0.0);
    let inter = w * h;
    inter / ((a[2] - a[0]) * (a[3] - a[1]) + (b[2] - b[0]) * (b[3] - b[1]) - inter)
}

fn normalized(v: &[f32]) -> Vec<f32> {
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-12);
    v.iter().map(|x| x / n).collect()
}

#[derive(Default)]
struct Stats {
    frames: usize,
    count_mismatch: Vec<String>,
    dets: usize,
    min_iou: f32,
    max_kps: f32,
    max_score: f32,
    aligned_px: usize,
    aligned_diff_px: usize,
    aligned_max: i32,
    min_feat_cos: f64,
    min_final_cos: f64,
    max_front: f64,
    retry_mismatch: Vec<String>,
    processed_count_mismatch: Vec<String>,
    processed: usize,
    min_proc_iou: f32,
    min_proc_cos: f64,
    max_proc_front: f64,
    crop_mismatch: usize,
}

fn check_detector(root: &Path, detector: &str) -> Result<(), String> {
    let dir = root.join("out/faces").join(detector);
    let fx: FacesFixture =
        serde_json::from_str(&std::fs::read_to_string(dir.join("faces.json")).unwrap()).unwrap();
    let started = std::time::Instant::now();
    let mut an = FaceAnalyzer::new(&models_dir(), detector, fx.det_thresh, false)
        .map_err(|e| e.to_string())?;
    let mut st = Stats {
        min_iou: 1.0,
        min_feat_cos: 1.0,
        min_final_cos: 1.0,
        min_proc_iou: 1.0,
        min_proc_cos: 1.0,
        ..Stats::default()
    };
    let mut errors = Vec::new();
    let (mean, std) = an.recognizer.input_mean_std();
    if (mean, std) != (fx.recognizer.input_mean, fx.recognizer.input_std) {
        errors.push(format!(
            "ArcFace mean/std {mean}/{std}, Python {}/{}",
            fx.recognizer.input_mean, fx.recognizer.input_std
        ));
    }
    for (id, want) in &fx.results {
        st.frames += 1;
        let img = frame(root, id);

        // Raw SCRFD output.
        let got = an
            .detector
            .detect(&img, fx.det_thresh)
            .map_err(|e| e.to_string())?;
        let raw = &want.raw_detection;
        if got.len() != raw.bboxes.len() {
            st.count_mismatch
                .push(format!("{id}: {} vs {}", got.len(), raw.bboxes.len()));
        } else {
            for (i, g) in got.iter().enumerate() {
                st.dets += 1;
                st.min_iou = st.min_iou.min(box_iou(&g.bbox, &raw.bboxes[i]));
                st.max_score = st.max_score.max((g.score - raw.scores[i]).abs());
                if let (Some(k), Some(w)) = (&g.kps, raw.kps.get(i)) {
                    st.max_kps = st.max_kps.max(max_kps_dist(k, w));
                }
            }
        }

        // Alignment + recognition from Python's keypoints.
        for (i, pf) in want.per_face.iter().enumerate() {
            let kps = &raw.kps[i];
            let aligned = align::norm_crop(&img, kps, an.recognizer.input_size());
            let npy = dir.join("aligned").join(format!("{id}_{i}.npy"));
            if npy.is_file() {
                let bgr: Array3<u8> = read_npy(&npy).unwrap();
                for (p, chunk) in aligned.data.chunks(3).enumerate() {
                    let (y, x) = (p / aligned.width, p % aligned.width);
                    let mut differs = false;
                    for c in 0..3 {
                        let d = i32::from(chunk[c]) - i32::from(bgr[[y, x, 2 - c]]);
                        st.aligned_max = st.aligned_max.max(d.abs());
                        differs |= d != 0;
                    }
                    st.aligned_px += 1;
                    st.aligned_diff_px += usize::from(differs);
                }
            }
            let feat = an
                .recognizer
                .get_feat(&aligned, false)
                .map_err(|e| e.to_string())?;
            let flip = an
                .recognizer
                .get_feat(&aligned, true)
                .map_err(|e| e.to_string())?;
            let sum: Vec<f32> = feat.iter().zip(&flip).map(|(a, b)| a + b).collect();
            st.min_feat_cos = st
                .min_feat_cos
                .min(cosine(&feat, &pf.feat))
                .min(cosine(&flip, &pf.feat_flip));
            st.min_final_cos = st.min_final_cos.min(cosine(&normalized(&sum), &pf.final_));
            let front = faces::estimate_frontality(Some(kps));
            st.max_front = st
                .max_front
                .max((front.unwrap_or(-1.0) - pf.frontality.unwrap_or(-1.0)).abs());
        }

        // FaceProcessor flow: analyze, padded retry, merge.
        let mut got: Vec<Face> = an.analyze(&img).map_err(|e| e.to_string())?;
        let retry = faces::needs_padded_retry(&got, img.height, img.width);
        if retry {
            let extra = an.detect_with_padding(&img).map_err(|e| e.to_string())?;
            got = faces::merge_faces(got, extra, faces::MERGE_IOU_THRESHOLD);
        }
        if retry != want.padded_retry_used {
            st.retry_mismatch.push(id.clone());
        }
        if got.len() != want.processed.len() {
            st.processed_count_mismatch.push(format!(
                "{id}: {} vs {}",
                got.len(),
                want.processed.len()
            ));
            continue;
        }
        for (g, w) in got.iter().zip(&want.processed) {
            st.processed += 1;
            st.min_proc_iou = st.min_proc_iou.min(box_iou(&g.bbox, &w.bbox_xyxy));
            let _ = w.det_score;
            let emb = g.embedding.as_deref().unwrap_or_default();
            st.min_proc_cos = st
                .min_proc_cos
                .min(cosine(&normalized(emb), &w.embedding_normalized));
            let front = faces::estimate_frontality(g.kps.as_ref()).unwrap_or(-1.0);
            st.max_proc_front = st
                .max_proc_front
                .max((front - w.frontality.unwrap_or(-1.0)).abs());
            let [x1, y1, x2, y2] = g.bbox.map(|v| v as i64);
            let (cx1, cy1, cx2, cy2) = faces::crop_with_margin_bounds(
                img.width,
                img.height,
                [x1, y1, x2 - x1, y2 - y1],
                0.2,
            );
            if [cy2 - cy1, cx2 - cx1] != w.crop_shape {
                st.crop_mismatch += 1;
            }
        }
    }
    println!(
        "{detector}: {} frames, {:.1}s\n  raw: {} dets, count mismatches {:?}, min IoU {:.5}, max kps {:.4}px, max score diff {:.2e}\n  \
         aligned: {}/{} px differ (max {}), min feat cos {:.6}, min final cos {:.6}, max frontality diff {:.2e}\n  \
         processed: {} faces, retry mismatches {:?}, count mismatches {:?}, min IoU {:.5}, min cos {:.6}, max frontality diff {:.2e}, crop mismatches {}",
        st.frames,
        started.elapsed().as_secs_f64(),
        st.dets,
        st.count_mismatch,
        st.min_iou,
        st.max_kps,
        st.max_score,
        st.aligned_diff_px,
        st.aligned_px,
        st.aligned_max,
        st.min_feat_cos,
        st.min_final_cos,
        st.max_front,
        st.processed,
        st.retry_mismatch,
        st.processed_count_mismatch,
        st.min_proc_iou,
        st.min_proc_cos,
        st.max_proc_front,
        st.crop_mismatch,
    );
    // §10.2: same count on >= 99% of images, IoU >= 0.98, kps within 1 px,
    // ArcFace cosine >= 0.995, frontality within 0.01.
    let allowed = st.frames / 100;
    if st.count_mismatch.len() > allowed || st.processed_count_mismatch.len() > allowed {
        errors.push("face counts differ on more than 1% of frames".into());
    }
    if st.min_iou < 0.98 || st.min_proc_iou < 0.98 {
        errors.push("box IoU below 0.98".into());
    }
    if st.max_kps > 1.0 {
        errors.push("keypoints more than 1 px apart".into());
    }
    if st.min_feat_cos < 0.995 || st.min_final_cos < 0.995 || st.min_proc_cos < 0.995 {
        errors.push("ArcFace cosine below 0.995".into());
    }
    if st.max_front > 0.01 || st.max_proc_front > 0.01 {
        errors.push("frontality differs by more than 0.01".into());
    }
    if st.crop_mismatch > 0 {
        errors.push(format!("{} crop shapes differ", st.crop_mismatch));
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(format!("{detector}: {}", errors.join("; ")))
    }
}

#[test]
#[ignore = "loads the InsightFace models; run with --ignored"]
fn faces_match_python() {
    let Some(root) = fixtures_dir() else { return };
    let mut failures = Vec::new();
    for detector in ["buffalo_l", "buffalo_s"] {
        if !root
            .join("out/faces")
            .join(detector)
            .join("faces.json")
            .is_file()
        {
            eprintln!("SKIP {detector}: no fixtures");
            continue;
        }
        if let Err(e) = check_detector(&root, detector) {
            failures.push(e);
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
