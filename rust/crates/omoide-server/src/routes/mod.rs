//! API route groups (PLAN §8.3).

use std::sync::Arc;

use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use omoide_tasks::processor::Context;
use omoide_tasks::session::Session;

use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

pub mod albums;
pub mod clip;
pub mod config;
pub mod events;
pub mod faces;
pub mod media;
pub mod memories;
pub mod person;
pub mod places;
pub mod processors;
pub mod review;
pub mod search;
pub mod stats;
pub mod tags;
pub mod tasks;
pub mod version;

/// Runs `f` with a task session on a blocking thread (the task crates'
/// synchronous code: deletes, sidecars, ffmpeg).
pub async fn with_session<T: Send + 'static>(
    state: &Arc<AppState>,
    f: impl FnOnce(&mut Session, &Context) -> ApiResult<T> + Send + 'static,
) -> ApiResult<T> {
    let state = state.clone();
    tokio::task::spawn_blocking(move || {
        let (pool, ctx) = state.profile_snapshot();
        let mut s = Session::open(state.rt.clone(), pool)?;
        f(&mut s, &ctx)
    })
    .await
    .map_err(ApiError::internal)?
}

/// FastAPI's answer for a `status_code=204` route returning `None`: an
/// empty body that still carries `content-type: application/json`.
pub fn no_content() -> Response {
    let mut r = StatusCode::NO_CONTENT.into_response();
    r.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    r
}
