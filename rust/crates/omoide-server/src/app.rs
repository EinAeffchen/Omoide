//! The axum app: `main.py`'s routers, mounts and middleware in Starlette's
//! matching order.
//!
//! Paths are registered exactly as FastAPI declares them (no trailing-slash
//! normalization): like Starlette, an unmatched GET falls through to the
//! SPA and any other unmatched method gets a JSON 405.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::Uri;
use axum::middleware::from_fn_with_state;
use axum::response::Response;
use axum::routing::{MethodRouter, any, get};

use crate::cors::{Cors, cors};
use crate::error::method_not_allowed;
use crate::files;
use crate::presentation;
use crate::routes::playback;
use crate::state::AppState;

/// Puts the presentation guard on a route's handlers. It is a
/// `MethodRouter` route layer, so a method the route lacks still gets its
/// 405 first (a `Router` route layer would answer 403).
pub fn guarded(
    route: MethodRouter<Arc<AppState>>,
    state: &Arc<AppState>,
) -> MethodRouter<Arc<AppState>> {
    route.route_layer(from_fn_with_state(state.clone(), presentation::guard))
}

/// Routes behind the presentation guard.
fn guarded_api(state: &Arc<AppState>) -> Router<Arc<AppState>> {
    let r = |route| guarded(route, state);
    Router::new()
        .route(
            "/api/media/{media_id}/converted",
            r(get(playback::converted)),
        )
        .route("/api/media/{media_id}/stream", r(get(playback::stream)))
}

/// Non-GET routes that only read (`@allow_in_presentation_mode`).
fn read_only_api() -> Router<Arc<AppState>> {
    Router::new()
}

/// `/static/{path}` with the prefix stripped, for `ServeDir`.
async fn static_mount(state: State<Arc<AppState>>, mut req: Request<Body>) -> Response {
    let path = req.uri().path().strip_prefix("/static").unwrap_or("/");
    let rest = match req.uri().query() {
        Some(q) => format!("{path}?{q}"),
        None => path.to_string(),
    };
    if let Ok(uri) = rest.parse::<Uri>() {
        *req.uri_mut() = uri;
    }
    files::static_files(state, req).await
}

pub fn router(state: Arc<AppState>) -> Router {
    router_with_cors(state, Cors::from_env())
}

pub fn router_with_cors(state: Arc<AppState>, cors_config: Cors) -> Router {
    Router::new()
        .merge(guarded_api(&state))
        .merge(read_only_api())
        .route("/thumbnails/", get(files::thumbnail))
        .route("/thumbnails/{*file_path}", get(files::thumbnail))
        .route("/originals/", get(files::original))
        .route("/originals/{*file_path}", get(files::original))
        .route("/static/", any(static_mount))
        .route("/static/{*path}", any(static_mount))
        .fallback(files::fallback)
        .method_not_allowed_fallback(|| async { method_not_allowed() })
        .with_state(state)
        .layer(from_fn_with_state(Arc::new(cors_config), cors))
        .layer(tower_http::catch_panic::CatchPanicLayer::custom(
            |_: Box<dyn std::any::Any + Send>| crate::error::internal_server_error(),
        ))
}
