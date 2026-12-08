//! The media processors (`app/processors/`).

mod auto_tagger;
mod blur;
mod embedding;
mod exif;
pub(crate) mod faces;

pub use auto_tagger::{AutoTagger, apply_tag_predictions, sync_sidecar};
pub use blur::BlurProcessor;
pub use embedding::EmbeddingExtractor;
pub use exif::ExifProcessor;
pub use faces::FaceProcessor;
