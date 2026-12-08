//! Processors, processing pipeline, background tasks and scheduler. PLAN.md §8.2, phase 3.

pub mod concurrency;
pub mod maintenance;
pub mod media_processing;
pub mod person_clustering;
pub mod pipeline;
pub mod processor;
pub mod processors;
pub mod registry;
pub mod scan;
pub mod session;
pub mod sidecars;
pub mod state;
