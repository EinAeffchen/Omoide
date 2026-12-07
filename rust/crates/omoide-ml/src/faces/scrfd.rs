//! SCRFD face detector: InsightFace 2.1 `model_zoo/scrfd.py` (`SCRFD.detect`
//! with `max_num=0`, one input size), models M5 (det_10g) and M6 (det_500m).

use std::path::Path;

use ndarray::Array4;
use ort::value::TensorRef;

use crate::MlError;
use crate::cv::{Mat, resize_linear};
use crate::session::{OnnxSession, SessionOptions, create_session_with};

/// InsightFace's default (and Omoide's `det_size`).
pub const DEFAULT_INPUT_SIZE: (usize, usize) = (640, 640);
pub const NMS_THRESH: f32 = 0.4;
const INPUT_MEAN: f32 = 127.5;
const INPUT_STD: f32 = 128.0;

/// One detection: `bbox` is `[x1, y1, x2, y2]` in frame pixels.
#[derive(Debug, Clone, PartialEq)]
pub struct Detection {
    pub bbox: [f32; 4],
    pub score: f32,
    pub kps: Option<[[f32; 2]; 5]>,
}

pub struct Scrfd {
    session: OnnxSession,
    input_name: String,
    /// `(width, height)` fed to the network.
    input_size: (usize, usize),
    fmc: usize,
    strides: Vec<usize>,
    num_anchors: usize,
    use_kps: bool,
}

impl Scrfd {
    /// Loads a SCRFD export; `det_size` applies when its input is dynamic
    /// (a fixed export keeps its own size, as `SCRFD.prepare` does).
    pub fn new(
        model_path: &Path,
        prefer_gpu: bool,
        det_size: (usize, usize),
    ) -> Result<Scrfd, MlError> {
        // A dynamic export runs at `det_size` only (TensorRT profile).
        let (w, h) = (det_size.0 as i64, det_size.1 as i64);
        let options = SessionOptions::default()
            .with_dim(None, 2, h, h)
            .with_dim(None, 3, w, w);
        let session = create_session_with(model_path, prefer_gpu, &options)?;
        let input = session
            .input_meta()
            .ok_or_else(|| MlError::Model("SCRFD model without inputs".into()))?;
        let outputs = session.outputs();
        let input_size = match input.shape.as_slice() {
            [_, _, h, w] if *h > 0 && *w > 0 => (*w as usize, *h as usize),
            _ => det_size,
        };
        let (fmc, strides, num_anchors, use_kps) = match outputs.len() {
            6 => (3, vec![8, 16, 32], 2, false),
            9 => (3, vec![8, 16, 32], 2, true),
            10 => (5, vec![8, 16, 32, 64, 128], 1, false),
            15 => (5, vec![8, 16, 32, 64, 128], 1, true),
            n => {
                return Err(MlError::Model(format!(
                    "unsupported SCRFD export with {n} outputs"
                )));
            }
        };
        Ok(Scrfd {
            session,
            input_name: input.name,
            input_size,
            fmc,
            strides,
            num_anchors,
            use_kps,
        })
    }

    pub fn session(&self) -> &OnnxSession {
        &self.session
    }

    pub fn input_size(&self) -> (usize, usize) {
        self.input_size
    }

    /// `SCRFD.detect(img, max_num=0)` on an RGB frame: candidates at or above
    /// `threshold`, NMS'd, sorted by descending score.
    pub fn detect(&mut self, rgb: &Mat, threshold: f32) -> Result<Vec<Detection>, MlError> {
        let mut candidates = self.detect_candidates(rgb, threshold)?;
        // np.argsort(-score, kind="stable"), again in `detect` and `nms`
        candidates.sort_by(|a, b| b.score.total_cmp(&a.score));
        Ok(nms(candidates, NMS_THRESH))
    }

    /// `_detect_candidates`: letterboxed resize, forward, decode, rescale.
    fn detect_candidates(&mut self, rgb: &Mat, threshold: f32) -> Result<Vec<Detection>, MlError> {
        let (in_w, in_h) = self.input_size;
        let im_ratio = rgb.height as f64 / rgb.width as f64;
        let model_ratio = in_h as f64 / in_w as f64;
        let (new_w, new_h) = if im_ratio > model_ratio {
            ((in_h as f64 / im_ratio) as usize, in_h)
        } else {
            (in_w, (in_w as f64 * im_ratio) as usize)
        };
        let det_scale = (new_h as f64 / rgb.height as f64) as f32;
        let resized = resize_linear(rgb, new_w, new_h);

        // det_img canvas (zeros) → blobFromImage(1/128, mean 127.5): the
        // frame is RGB already, so InsightFace's BGR→RGB swap is implicit.
        let mut blob = Array4::<f32>::from_elem((1, 3, in_h, in_w), (0.0 - INPUT_MEAN) / INPUT_STD);
        for y in 0..new_h {
            for x in 0..new_w {
                let px = &resized.data[(y * new_w + x) * 3..][..3];
                for c in 0..3 {
                    blob[[0, c, y, x]] = (f32::from(px[c]) - INPUT_MEAN) / INPUT_STD;
                }
            }
        }
        let outputs = self
            .session
            .session
            .run(ort::inputs![self.input_name.as_str() => TensorRef::from_array_view(&blob)?])?;
        let mut tensors = Vec::with_capacity(outputs.len());
        for i in 0..outputs.len() {
            let (_, data) = outputs[i].try_extract_tensor::<f32>()?;
            // Batched exports have a leading dim of 1: same data either way.
            tensors.push(data.to_vec());
        }

        let mut found = Vec::new();
        for (idx, &stride) in self.strides.iter().enumerate() {
            let scores = &tensors[idx];
            let bbox_preds = &tensors[idx + self.fmc];
            let kps_preds = self.use_kps.then(|| &tensors[idx + self.fmc * 2]);
            let (height, width) = (in_h / stride, in_w / stride);
            let stride_f = stride as f32;
            let mut anchor = 0usize;
            for y in 0..height {
                for x in 0..width {
                    let (cx, cy) = ((x * stride) as f32, (y * stride) as f32);
                    for _ in 0..self.num_anchors {
                        let i = anchor;
                        anchor += 1;
                        let Some(&score) = scores.get(i) else {
                            continue;
                        };
                        if score < threshold {
                            continue;
                        }
                        let d = &bbox_preds[i * 4..i * 4 + 4];
                        let bbox = [
                            (cx - d[0] * stride_f) / det_scale,
                            (cy - d[1] * stride_f) / det_scale,
                            (cx + d[2] * stride_f) / det_scale,
                            (cy + d[3] * stride_f) / det_scale,
                        ];
                        let kps = kps_preds.map(|k| {
                            let k = &k[i * 10..i * 10 + 10];
                            std::array::from_fn(|p| {
                                [
                                    (cx + k[p * 2] * stride_f) / det_scale,
                                    (cy + k[p * 2 + 1] * stride_f) / det_scale,
                                ]
                            })
                        });
                        found.push(Detection { bbox, score, kps });
                    }
                }
            }
        }
        Ok(found)
    }
}

/// `SCRFD.nms`: greedy, +1 pixel area convention, keeps IoU <= `thresh`.
/// `dets` must be sorted by descending score (stable).
pub fn nms(dets: Vec<Detection>, thresh: f32) -> Vec<Detection> {
    let areas: Vec<f32> = dets
        .iter()
        .map(|d| (d.bbox[2] - d.bbox[0] + 1.0) * (d.bbox[3] - d.bbox[1] + 1.0))
        .collect();
    let mut order: Vec<usize> = (0..dets.len()).collect();
    let mut keep = Vec::new();
    while let Some((&i, rest)) = order.split_first() {
        keep.push(i);
        let a = dets[i].bbox;
        order = rest
            .iter()
            .copied()
            .filter(|&j| {
                let b = dets[j].bbox;
                let w = (a[2].min(b[2]) - a[0].max(b[0]) + 1.0).max(0.0);
                let h = (a[3].min(b[3]) - a[1].max(b[1]) + 1.0).max(0.0);
                let inter = w * h;
                inter / (areas[i] + areas[j] - inter) <= thresh
            })
            .collect();
    }
    let mut dets: Vec<Option<Detection>> = dets.into_iter().map(Some).collect();
    keep.into_iter().filter_map(|i| dets[i].take()).collect()
}
