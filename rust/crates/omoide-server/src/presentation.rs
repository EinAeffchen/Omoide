//! `app/presentation.py`: in presentation mode only reads pass.
//!
//! The guard is a route layer, so like FastAPI's app-wide dependency it
//! runs after routing (an unknown path or method still gets its 404/405)
//! and before parameter validation. Read-only non-GET endpoints
//! (`@allow_in_presentation_mode`) are added to the router without it.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::Method;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

const DETAIL: &str = "Not allowed in presentation mode.";

/// `ensure_writable()`: for helpers and task launchers.
pub fn ensure_writable(state: &AppState) -> ApiResult<()> {
    if state.env.temporary_profile {
        return Err(ApiError::forbidden(
            "Changes and scans are disabled in a temporary profile.",
        ));
    }
    if state.settings().general.presentation_mode {
        return Err(ApiError::forbidden(DETAIL));
    }
    Ok(())
}

/// `enforce_presentation_mode`.
pub async fn guard(State(state): State<Arc<AppState>>, req: Request<Body>, next: Next) -> Response {
    let safe = matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS);
    if !safe && let Err(error) = ensure_writable(&state) {
        return error.into_response();
    }
    next.run(req).await
}

/// A router's `Depends(ensure_writable)` (`app/api/config.py`): in
/// presentation mode every method is refused, reads included, because even
/// the configuration exposes filesystem paths.
pub async fn writable_guard(
    State(state): State<Arc<AppState>>,
    req: Request<Body>,
    next: Next,
) -> Response {
    if let Err(e) = ensure_writable(&state) {
        return e.into_response();
    }
    next.run(req).await
}
