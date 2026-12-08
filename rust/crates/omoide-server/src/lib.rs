//! The axum server (PLAN.md §8.3, phase 4): API routes, file serving, the
//! static web bundle and the SPA fallback.

pub mod app;
pub mod cors;
pub mod error;
pub mod files;
pub mod params;
pub mod presentation;
pub mod routes;
pub mod startup;
pub mod state;

pub use app::router;
pub use state::AppState;
