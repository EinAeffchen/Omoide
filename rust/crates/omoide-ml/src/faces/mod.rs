//! Face detection and recognition (PLAN.md §5.3, models M5–M7): the parts of
//! InsightFace 2.1 that Omoide uses (`FaceAnalysis` with detection +
//! recognition) and the model-level logic of `app/processors/faces.py`
//! (flip test-time augmentation, padded retry, merging, frontality).

pub mod align;
pub mod arcface;
pub mod scrfd;

use std::path::{Path, PathBuf};

use crate::MlError;
use crate::cv::{Mat, copy_make_border};
use crate::download::{download_checked, file_error, http_client, lock_cache};

pub use arcface::ArcFace;
pub use scrfd::{Detection, Scrfd};

/// `insightface.utils.storage.MODEL_ZOO_RELEASE_DOWNLOAD_URL`.
pub const MODEL_ZOO_URL: &str =
    "https://github.com/deepinsight/insightface/releases/download/model-zoo/";
/// Upstream terms of the pretrained packs (non-commercial research only).
pub const INSIGHTFACE_TERMS: &str = "https://github.com/deepinsight/insightface#license";
/// Recognition always uses buffalo_l's model: buffalo_s ships a different
/// recognizer whose embeddings are incompatible with stored ones.
pub const RECOGNITION_PACK: &str = "buffalo_l";
pub const RECOGNITION_MODEL: &str = "w600k_r50.onnx";

/// `FaceProcessor.PADDED_RETRY_PAD_PCT` / `PADDED_RETRY_AREA_FRACTION`.
pub const PADDED_RETRY_PAD_PCT: f64 = 0.3;
pub const PADDED_RETRY_AREA_FRACTION: f64 = 0.3;
const PADDED_RETRY_FILL: [u8; 3] = [114, 114, 114];
/// `_merge_faces` default.
pub const MERGE_IOU_THRESHOLD: f32 = 0.45;

/// `FaceDetectionModel` values and their detector file.
pub fn detector_file(pack: &str) -> Option<&'static str> {
    match pack {
        "buffalo_l" => Some("det_10g.onnx"),
        "buffalo_s" => Some("det_500m.onnx"),
        _ => None,
    }
}

/// Installs or repairs the models used from an InsightFace pack.
pub fn ensure_pack(models_dir: &Path, name: &str) -> Result<PathBuf, MlError> {
    ensure_pack_from(models_dir, name, |zip, required| {
        tracing::info!(
            pack = name,
            terms = INSIGHTFACE_TERMS,
            "Downloading InsightFace face models (pretrained weights for non-commercial research only)"
        );
        download_checked(
            http_client(),
            &format!("{MODEL_ZOO_URL}{name}.zip"),
            zip,
            |path| pack_archive(path, required).is_ok(),
        )
    })
}

fn ensure_pack_from(
    models_dir: &Path,
    name: &str,
    download: impl FnOnce(&Path, &[&str]) -> Result<(), MlError>,
) -> Result<PathBuf, MlError> {
    let required: &[&str] = match name {
        RECOGNITION_PACK => &["det_10g.onnx", RECOGNITION_MODEL],
        "buffalo_s" => &["det_500m.onnx"],
        _ => return Err(MlError::Model(format!("unknown InsightFace pack {name:?}"))),
    };
    let root = models_dir.join("models");
    let dir = root.join(name);
    let valid =
        |dir: &Path, file: &str| crate::onnx_proto::model_files_valid(&dir.join(file), false);
    let complete = |dir: &Path| required.iter().all(|file| valid(dir, file));
    if complete(&dir) {
        return Ok(dir);
    }
    let _lock = lock_cache(&root.join(format!(".{name}.lock")))?;
    if complete(&dir) {
        return Ok(dir);
    }
    tracing::info!(directory = %dir.display(), "Repairing InsightFace models");
    let zip_path = root.join(format!("{name}.zip"));
    let staging = tempfile::tempdir_in(&root).map_err(file_error(&root))?;
    let extracted = staging.path().join(name);
    let extract = || {
        pack_archive(&zip_path, required)?
            .extract(&extracted)
            .map_err(|e| MlError::Model(format!("{}: {e}", zip_path.display())))?;
        if complete(&extracted) {
            Ok(())
        } else {
            Err(MlError::Model(format!(
                "{}: invalid InsightFace models",
                zip_path.display()
            )))
        }
    };
    if extract().is_err() {
        if extracted.is_dir() {
            std::fs::remove_dir_all(&extracted).map_err(file_error(&extracted))?;
        }
        download(&zip_path, required)?;
        extract()?;
    }
    if dir.is_dir() {
        for file in required.iter().filter(|file| !valid(&dir, file)) {
            let dest = dir.join(file);
            std::fs::rename(extracted.join(file), &dest).map_err(file_error(&dest))?;
        }
    } else {
        std::fs::rename(&extracted, &dir).map_err(file_error(&dir))?;
    }
    Ok(dir)
}

fn pack_archive(path: &Path, required: &[&str]) -> Result<zip::ZipArchive<std::fs::File>, MlError> {
    let file = std::fs::File::open(path).map_err(file_error(path))?;
    let invalid = |e| MlError::Model(format!("{}: {e}", path.display()));
    let mut archive = zip::ZipArchive::new(file).map_err(invalid)?;
    for name in required {
        let entry = archive.by_name(name).map_err(invalid)?;
        if !entry.is_file() || entry.size() == 0 {
            return Err(MlError::Model(format!(
                "{}: invalid {name}",
                path.display()
            )));
        }
    }
    Ok(archive)
}

#[cfg(test)]
#[test]
fn face_pack_repairs_from_cached_archive() {
    use std::io::Write;

    let models = tempfile::tempdir().unwrap();
    let root = models.path().join("models");
    let dir = root.join(RECOGNITION_PACK);
    std::fs::create_dir_all(&dir).unwrap();
    let onnx = b"\x3a\x02\x08\x01";
    std::fs::write(dir.join("det_10g.onnx"), onnx).unwrap();
    std::fs::write(dir.join(RECOGNITION_MODEL), b"\x3a\x02\x08").unwrap();
    let mut archive =
        zip::ZipWriter::new(std::fs::File::create(root.join("buffalo_l.zip")).unwrap());
    for filename in ["det_10g.onnx", RECOGNITION_MODEL] {
        archive
            .start_file(filename, zip::write::SimpleFileOptions::default())
            .unwrap();
        archive.write_all(onnx).unwrap();
    }
    drop(archive.finish().unwrap());
    for _ in 0..2 {
        assert_eq!(
            ensure_pack_from(models.path(), RECOGNITION_PACK, |_, _| panic!(
                "offline repair"
            ))
            .unwrap(),
            dir
        );
        assert_eq!(std::fs::read(dir.join(RECOGNITION_MODEL)).unwrap(), onnx);
    }
}

/// An InsightFace `Face` after `FaceProcessor._analyze`: `bbox` is
/// `[x1, y1, x2, y2]`, `embedding` the raw sum of the crop's and its mirror's
/// features (normalized only when stored).
#[derive(Debug, Clone, PartialEq)]
pub struct Face {
    pub bbox: [f32; 4],
    pub kps: Option<[[f32; 2]; 5]>,
    pub det_score: f32,
    pub embedding: Option<Vec<f32>>,
}

/// `FaceAnalysis(allowed_modules=["detection", "recognition"])` with
/// Omoide's detector swap and flip-TTA.
pub struct FaceAnalyzer {
    pub detector: Scrfd,
    pub recognizer: ArcFace,
    pub det_thresh: f32,
}

impl FaceAnalyzer {
    /// `FaceProcessor._build_face_analysis` + `prepare(det_size=(640, 640),
    /// det_thresh=face_recognition_min_confidence)`. `detector_pack` is
    /// `face_recognition.face_detection_model` (`buffalo_l` | `buffalo_s`).
    pub fn new(
        models_dir: &Path,
        detector_pack: &str,
        det_thresh: f32,
        prefer_gpu: bool,
    ) -> Result<FaceAnalyzer, MlError> {
        let det_file = detector_file(detector_pack).ok_or_else(|| {
            MlError::Model(format!("unknown face detection model {detector_pack:?}"))
        })?;
        let rec_dir = ensure_pack(models_dir, RECOGNITION_PACK)?;
        let det_dir = if detector_pack == RECOGNITION_PACK {
            rec_dir.clone()
        } else {
            ensure_pack(models_dir, detector_pack)?
        };
        let existing = |path: PathBuf| {
            if path.is_file() {
                Ok(path)
            } else {
                Err(MlError::MissingFile(path))
            }
        };
        let detector = Scrfd::new(
            &existing(det_dir.join(det_file))?,
            prefer_gpu,
            scrfd::DEFAULT_INPUT_SIZE,
        )?;
        let recognizer = ArcFace::new(&existing(rec_dir.join(RECOGNITION_MODEL))?, prefer_gpu)?;
        tracing::info!(
            "FaceProcessor: using {detector_pack} detector on {}",
            detector
                .session()
                .providers()
                .first()
                .copied()
                .unwrap_or("CPUExecutionProvider")
        );
        Ok(FaceAnalyzer {
            detector,
            recognizer,
            det_thresh,
        })
    }

    /// `FaceProcessor._analyze(rgb)`: detect, then embed each face as
    /// `feat(aligned) + feat(mirrored aligned)`, one face per call.
    pub fn analyze(&mut self, rgb: &Mat) -> Result<Vec<Face>, MlError> {
        let detections = self.detector.detect(rgb, self.det_thresh)?;
        let mut faces = Vec::with_capacity(detections.len());
        for det in detections {
            let embedding = match &det.kps {
                Some(kps) => {
                    let aligned = align::norm_crop(rgb, kps, self.recognizer.input_size());
                    let feat = self.recognizer.get_feat(&aligned, false)?;
                    let mirrored = self.recognizer.get_feat(&aligned, true)?;
                    Some(feat.iter().zip(&mirrored).map(|(a, b)| a + b).collect())
                }
                None => None,
            };
            faces.push(Face {
                bbox: det.bbox,
                kps: det.kps,
                det_score: det.score,
                embedding,
            });
        }
        Ok(faces)
    }

    /// `_detect_with_padding_fallback`: detection on a copy padded by 30% per
    /// side with gray 114, boxes and keypoints shifted back. Python logs and
    /// swallows an error here ("Padded-retry detection failed on media …");
    /// the caller does that with the returned error.
    pub fn detect_with_padding(&mut self, rgb: &Mat) -> Result<Vec<Face>, MlError> {
        let pad_x = (rgb.width as f64 * PADDED_RETRY_PAD_PCT) as usize;
        let pad_y = (rgb.height as f64 * PADDED_RETRY_PAD_PCT) as usize;
        let padded = copy_make_border(rgb, pad_y, pad_y, pad_x, pad_x, &PADDED_RETRY_FILL);
        let mut faces = self.analyze(&padded)?;
        let (ox, oy) = (pad_x as f32, pad_y as f32);
        for f in &mut faces {
            f.bbox = [
                f.bbox[0] - ox,
                f.bbox[1] - oy,
                f.bbox[2] - ox,
                f.bbox[3] - oy,
            ];
            if let Some(kps) = &mut f.kps {
                for p in kps.iter_mut() {
                    p[0] -= ox;
                    p[1] -= oy;
                }
            }
        }
        Ok(faces)
    }
}

/// `FaceProcessor._iou` (no +1 convention), in float32 like the numpy boxes.
pub fn iou(a: &[f32; 4], b: &[f32; 4]) -> f32 {
    let (ix1, iy1) = (a[0].max(b[0]), a[1].max(b[1]));
    let (ix2, iy2) = (a[2].min(b[2]), a[3].min(b[3]));
    let inter = (ix2 - ix1).max(0.0) * (iy2 - iy1).max(0.0);
    if inter == 0.0 {
        return 0.0;
    }
    let area_a = (a[2] - a[0]) * (a[3] - a[1]);
    let area_b = (b[2] - b[0]) * (b[3] - b[1]);
    let union = area_a + area_b - inter;
    if union > 0.0 { inter / union } else { 0.0 }
}

/// `_merge_faces`: appends the faces of `extra` that overlap no face already
/// merged by more than `iou_threshold`.
pub fn merge_faces(base: Vec<Face>, extra: Vec<Face>, iou_threshold: f32) -> Vec<Face> {
    let mut merged = base;
    for fb in extra {
        if !merged
            .iter()
            .any(|fa| iou(&fa.bbox, &fb.bbox) > iou_threshold)
        {
            merged.push(fb);
        }
    }
    merged
}

/// `_needs_padded_retry`: nothing found, or a face covering more than 30% of
/// the frame.
pub fn needs_padded_retry(faces: &[Face], frame_h: usize, frame_w: usize) -> bool {
    if faces.is_empty() {
        return true;
    }
    let frame_area = (frame_h * frame_w) as f64;
    if frame_area <= 0.0 {
        return false;
    }
    faces.iter().any(|f| {
        let [x1, y1, x2, y2] = f.bbox.map(f64::from);
        let area = (x2 - x1).max(0.0) * (y2 - y1).max(0.0);
        area / frame_area > PADDED_RETRY_AREA_FRACTION
    })
}

/// `_estimate_frontality(kps)`: the nose projected onto the eye line; 1.0 at
/// the midpoint, 0.0 at or beyond an eye. `None` without keypoints.
pub fn estimate_frontality(kps: Option<&[[f32; 2]; 5]>) -> Option<f64> {
    let pts = kps?.map(|p| p.map(f64::from));
    let (le, re, nose) = (pts[0], pts[1], pts[2]);
    let eye = [re[0] - le[0], re[1] - le[1]];
    let denom = eye[0] * eye[0] + eye[1] * eye[1];
    if !denom.is_finite() || denom <= 1e-6 {
        return Some(0.0);
    }
    let t = ((nose[0] - le[0]) * eye[0] + (nose[1] - le[1]) * eye[1]) / denom;
    if !t.is_finite() {
        return None;
    }
    Some((1.0 - 2.0 * (t - 0.5).abs()).clamp(0.0, 1.0))
}

/// `_crop_with_margin(img, [x, y, w, h], pad_pct)` as pixel bounds
/// `(x1, y1, x2, y2)` (exclusive end), clamped to the frame.
pub fn crop_with_margin_bounds(
    frame_w: usize,
    frame_h: usize,
    bbox_xywh: [i64; 4],
    pad_pct: f64,
) -> (usize, usize, usize, usize) {
    let [x, y, w, h] = bbox_xywh;
    let pad_x = (w as f64 * pad_pct) as i64;
    let pad_y = (h as f64 * pad_pct) as i64;
    // max(0, ·) on the starts, min(size, ·) on the ends, then numpy slice
    // semantics (a negative end counts from the far edge).
    let x1 = (x - pad_x).max(0);
    let y1 = (y - pad_y).max(0);
    let x2 = (x + w + pad_x).min(frame_w as i64);
    let y2 = (y + h + pad_y).min(frame_h as i64);
    let (x1, x2) = py_slice(x1, x2, frame_w);
    let (y1, y2) = py_slice(y1, y2, frame_h);
    (x1, y1, x2, y2)
}

/// Bounds of `seq[start:stop]` for a sequence of length `len`.
fn py_slice(start: i64, stop: i64, len: usize) -> (usize, usize) {
    let len = len as i64;
    let norm = |v: i64| if v < 0 { (v + len).max(0) } else { v.min(len) };
    let (start, stop) = (norm(start), norm(stop));
    (start as usize, stop.max(start) as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn face(bbox: [f32; 4], score: f32) -> Face {
        Face {
            bbox,
            kps: None,
            det_score: score,
            embedding: None,
        }
    }

    #[test]
    fn nms_uses_plus_one_areas_and_keeps_order() {
        let det = |bbox, score| Detection {
            bbox,
            score,
            kps: None,
        };
        // IoU with +1: inter 10*11=110 → 110/(121+121-110)=0.833 → dropped
        let kept = scrfd::nms(
            vec![
                det([0.0, 0.0, 10.0, 10.0], 0.9),
                det([0.0, -1.0, 10.0, 9.0], 0.8),
                det([20.0, 20.0, 30.0, 30.0], 0.7),
            ],
            0.4,
        );
        assert_eq!(kept.iter().map(|d| d.score).collect::<Vec<_>>(), [0.9, 0.7]);
    }

    #[test]
    fn merge_and_retry_rules() {
        let a = face([0.0, 0.0, 10.0, 10.0], 0.9);
        let overlapping = face([1.0, 1.0, 11.0, 11.0], 0.8); // IoU 81/119 = 0.68
        let separate = face([50.0, 50.0, 60.0, 60.0], 0.8);
        let merged = merge_faces(
            vec![a.clone()],
            vec![overlapping, separate.clone()],
            MERGE_IOU_THRESHOLD,
        );
        assert_eq!(merged, vec![a.clone(), separate]);
        assert!(needs_padded_retry(&[], 100, 100));
        assert!(!needs_padded_retry(std::slice::from_ref(&a), 100, 100)); // 1% of the frame
        assert!(needs_padded_retry(
            &[face([0.0, 0.0, 60.0, 60.0], 0.9)],
            100,
            100
        )); // 36%
    }

    #[test]
    fn frontality_projects_the_nose() {
        let kps = |nose_x: f32| {
            [
                [0.0, 0.0],
                [10.0, 0.0],
                [nose_x, 5.0],
                [0.0, 0.0],
                [0.0, 0.0],
            ]
        };
        assert_eq!(estimate_frontality(Some(&kps(5.0))), Some(1.0));
        assert_eq!(estimate_frontality(Some(&kps(7.5))), Some(0.5));
        assert_eq!(estimate_frontality(Some(&kps(12.0))), Some(0.0));
        assert_eq!(estimate_frontality(Some(&[[3.0, 3.0]; 5])), Some(0.0));
        assert_eq!(estimate_frontality(None), None);
    }

    #[test]
    fn crop_bounds_follow_numpy_slicing() {
        assert_eq!(
            crop_with_margin_bounds(100, 80, [10, 10, 20, 30], 0.2),
            (6, 4, 34, 46)
        );
        assert_eq!(
            crop_with_margin_bounds(100, 80, [-5, 70, 20, 30], 0.2),
            (0, 64, 19, 80)
        );
        // A box left of the frame: the negative end counts from the right.
        assert_eq!(
            crop_with_margin_bounds(100, 80, [-50, 0, 10, 10], 0.2),
            (0, 0, 62, 12)
        );
    }

    #[test]
    fn umeyama_recovers_a_similarity() {
        let src = align::ARCFACE_DST;
        let close = |m: [[f64; 3]; 2], want: [[f64; 3]; 2]| {
            for r in 0..2 {
                for c in 0..3 {
                    assert!((m[r][c] - want[r][c]).abs() < 1e-4, "{m:?}");
                }
            }
        };
        close(
            align::umeyama(&src, &src).unwrap(),
            [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
        );
        // dst = 2 * R(90°) * src + (5, -3)
        let dst = src.map(|[x, y]| [-2.0 * y + 5.0, 2.0 * x - 3.0]);
        close(
            align::umeyama(&src, &dst).unwrap(),
            [[0.0, -2.0, 5.0], [2.0, 0.0, -3.0]],
        );
        assert_eq!(align::umeyama(&[[1.0, 1.0]; 5], &src), None);
    }
}
