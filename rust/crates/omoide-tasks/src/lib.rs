//! Processors, processing pipeline, background tasks and scheduler. PLAN.md §8.2, phase 3.

pub mod backfill;
pub mod blur_scores;
pub mod clip_build;
pub mod concurrency;
pub mod conversion;
pub mod custom_tagging;
pub mod duplicates;
pub mod export;
pub mod maintenance;
pub mod media_processing;
pub mod organize;
pub mod person_clustering;
pub mod pipeline;
pub mod processor;
pub mod processors;
pub mod registry;
pub mod scan;
pub mod scheduler;
pub mod session;
pub mod sidecars;
pub mod state;
