//! ONNX inference and ML algorithms: CLIP, faces, RAM++, tagging, clustering,
//! phash, blur. PLAN.md §5, phase 2.

pub mod blur;
pub mod clip;
pub mod cluster;
pub mod cv;
pub mod download;
pub mod faces;
pub mod geocode;
#[cfg(all(windows, feature = "tensorrt"))]
mod nvidia;
pub mod onnx_proto;
pub mod phash;
pub mod pillow;
pub mod ram;
pub mod session;
pub mod tagging;

use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum MlError {
    #[error("ONNX Runtime: {0}")]
    Ort(#[from] ort::Error),
    #[error("model file not found: {}", .0.display())]
    MissingFile(PathBuf),
    #[error("I/O error on {}: {source}", path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("download of {url} failed: {message}")]
    Download { url: String, message: String },
    #[error("{0}")]
    Model(String),
}
