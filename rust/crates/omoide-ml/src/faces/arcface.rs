//! ArcFace recognition: InsightFace 2.1 `model_zoo/arcface_onnx.py`
//! (`ArcFaceONNX.get_feat`), model M7 (`w600k_r50`).

use std::path::Path;

use ndarray::Array4;
use ort::value::TensorRef;

use crate::MlError;
use crate::cv::Mat;
use crate::onnx_proto::first_node_names;
use crate::session::{OnnxSession, create_session};

pub struct ArcFace {
    session: OnnxSession,
    input_name: String,
    input_mean: f32,
    input_std: f32,
    /// Square crop side (`input_size[0]`).
    input_size: usize,
}

impl ArcFace {
    pub fn new(model_path: &Path, prefer_gpu: bool) -> Result<ArcFace, MlError> {
        // MXNet-converted exports normalize inside the graph: they start with
        // Sub/Mul nodes among the first eight (`find_sub and find_mul`).
        let names = first_node_names(model_path, 8)?;
        let find_sub = names
            .iter()
            .any(|n| n.starts_with("Sub") || n.starts_with("_minus"));
        let find_mul = names
            .iter()
            .any(|n| n.starts_with("Mul") || n.starts_with("_mul"));
        let (input_mean, input_std) = if find_sub && find_mul {
            (0.0, 1.0)
        } else {
            (127.5, 127.5)
        };
        let session = create_session(model_path, prefer_gpu)?;
        let input = session
            .input_meta()
            .ok_or_else(|| MlError::Model("ArcFace model without inputs".into()))?;
        let input_size = match input.shape.as_slice() {
            [_, _, _, w] if *w > 0 => *w as usize,
            _ => {
                return Err(MlError::Model(format!(
                    "ArcFace input shape {:?}",
                    input.shape
                )));
            }
        };
        if session.outputs().len() != 1 {
            return Err(MlError::Model("ArcFace export must have one output".into()));
        }
        Ok(ArcFace {
            session,
            input_name: input.name,
            input_mean,
            input_std,
            input_size,
        })
    }

    pub fn input_size(&self) -> usize {
        self.input_size
    }

    pub fn input_mean_std(&self) -> (f32, f32) {
        (self.input_mean, self.input_std)
    }

    pub fn session(&self) -> &OnnxSession {
        &self.session
    }

    /// `get_feat([aligned])`: raw (unnormalized) features of one RGB crop,
    /// mirrored horizontally when `flip` (`aligned[:, ::-1]`).
    pub fn get_feat(&mut self, aligned: &Mat, flip: bool) -> Result<Vec<f32>, MlError> {
        let side = self.input_size;
        if aligned.width != side || aligned.height != side || aligned.channels != 3 {
            return Err(MlError::Model(format!(
                "ArcFace expects a {side}x{side} RGB crop, got {}x{}x{}",
                aligned.width, aligned.height, aligned.channels
            )));
        }
        // blobFromImages(1/std, mean, swapRB=True) on a BGR crop == RGB here:
        // (p - mean) * float32(1/std)
        let scale = (1.0f64 / f64::from(self.input_std)) as f32;
        let mut blob = Array4::<f32>::zeros((1, 3, side, side));
        for y in 0..side {
            for x in 0..side {
                let sx = if flip { side - 1 - x } else { x };
                let px = &aligned.data[(y * side + sx) * 3..][..3];
                for c in 0..3 {
                    blob[[0, c, y, x]] = (f32::from(px[c]) - self.input_mean) * scale;
                }
            }
        }
        let outputs = self
            .session
            .session
            .run(ort::inputs![self.input_name.as_str() => TensorRef::from_array_view(&blob)?])?;
        let (_, data) = outputs[0].try_extract_tensor::<f32>()?;
        Ok(data.to_vec())
    }
}
