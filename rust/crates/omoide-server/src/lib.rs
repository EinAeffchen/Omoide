//! The axum server (PLAN.md §8.3, phase 4): API routes, file serving, the
//! static web bundle and the SPA fallback.

pub mod app;
pub mod body;
pub mod cors;
pub mod error;
pub mod files;
pub mod launch;
pub mod models;
pub mod multipart;
pub mod pagination;
pub mod params;
pub mod person_names;
pub mod presentation;
pub mod pyjson;
pub mod releases;
pub mod routes;
pub mod startup;
pub mod state;

pub use app::router;
pub use state::AppState;
