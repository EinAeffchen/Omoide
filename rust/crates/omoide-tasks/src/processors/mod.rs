//! The media processors (`app/processors/`).

mod blur;
mod embedding;
mod exif;

pub use blur::BlurProcessor;
pub use embedding::EmbeddingExtractor;
pub use exif::ExifProcessor;
