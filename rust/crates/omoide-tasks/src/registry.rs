//! `app/processor_registry.py`: the processors, sorted by `order`, kept
//! between tasks so loaded models stay warm.

use crate::processor::MediaProcessor;
use crate::processors::{
    AutoTagger, BlurProcessor, EmbeddingExtractor, ExifProcessor, FaceProcessor,
};
use std::sync::{Mutex, MutexGuard};

/// The registered processor names, in run order.
pub const PROCESSOR_NAMES: [&str; 5] = [
    "exif",
    "blur",
    "embedding_extractor",
    "faces",
    "auto_tagger",
];

/// `load_processors()`: a new instance of every processor, sorted by order.
pub fn load_processors() -> Vec<Box<dyn MediaProcessor>> {
    let mut procs: Vec<Box<dyn MediaProcessor>> = vec![
        Box::<BlurProcessor>::default(),
        Box::<ExifProcessor>::default(),
        Box::<EmbeddingExtractor>::default(),
        Box::<FaceProcessor>::default(),
        Box::<AutoTagger>::default(),
    ];
    procs.sort_by_key(|p| p.order());
    tracing::info!(
        "Processors loaded in order: {:?}",
        procs.iter().map(|p| p.name()).collect::<Vec<_>>()
    );
    procs
}

/// The shared processor list (Python's module-level `processors`). A task
/// holds the lock while it runs, after taking the heavy-write lock.
#[derive(Default)]
pub struct Registry {
    procs: Mutex<Vec<Box<dyn MediaProcessor>>>,
}

impl Registry {
    pub fn new() -> Registry {
        Registry::default()
    }

    pub fn lock(&self) -> MutexGuard<'_, Vec<Box<dyn MediaProcessor>>> {
        self.procs.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `reset_processors()`: unload and forget, so the next task reloads.
    pub fn reset(&self) {
        let mut procs = self.lock();
        for p in procs.iter_mut() {
            p.unload();
        }
        procs.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_matches_names() {
        let names: Vec<_> = load_processors().iter().map(|p| p.name()).collect();
        assert_eq!(names, PROCESSOR_NAMES);
    }
}
