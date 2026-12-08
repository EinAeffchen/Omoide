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
use axum::routing::{MethodRouter, any, delete, get, patch, post};

use crate::cors::{Cors, cors};
use crate::error::method_not_allowed;
use crate::files;
use crate::presentation;
use crate::routes::media::{core, desktop, folders, geotagging, listing, playback, scenes};
use crate::routes::{processors, search};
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

/// Routes behind the presentation guard, in FastAPI's registration order
/// (axum prefers static segments, which gives the same matches here).
fn guarded_api(state: &Arc<AppState>) -> Router<Arc<AppState>> {
    let r = |route| guarded(route, state);
    Router::new()
        // api/processors.py
        .route(
            "/api/media/{media_id}/processors/{processor_name}",
            r(get(processors::get_processor)),
        )
        .route(
            "/api/media/{media_id}/converter",
            r(post(processors::start_conversion)),
        )
        // api/media: listing, geotagging, folders, desktop, core, scenes, playback
        .route("/api/media/", r(get(listing::list_media)))
        .route("/api/media/locations", r(get(listing::list_locations)))
        .route("/api/media/images", r(get(listing::list_images)))
        .route("/api/media/videos", r(get(listing::list_videos)))
        .route("/api/media/favorites", r(get(listing::list_favorites)))
        .route(
            "/api/media/missing-geo",
            r(get(geotagging::get_missing_geo)),
        )
        .route(
            "/api/media/missing-geo/folders",
            r(get(geotagging::get_missing_geo_folders)),
        )
        .route("/api/media/folders", r(get(folders::list_media_folders)))
        .route(
            "/api/media/{media_id}/open-tinge",
            r(post(desktop::open_in_tinge)),
        )
        .route(
            "/api/media/{media_id}/open-folder",
            r(post(desktop::open_media_folder)),
        )
        .route(
            "/api/media/{media_id}/open-file",
            r(post(desktop::open_media_file)),
        )
        .route("/api/media/{media_id}/xmp", r(post(core::write_media_xmp)))
        .route(
            "/api/media/{media_id}",
            r(get(core::get_media).delete(core::delete_media_record)),
        )
        .route(
            "/api/media/{media_id}/file",
            r(delete(core::delete_media_file)),
        )
        .route(
            "/api/media/{media_id}/get-similar",
            r(get(core::get_similar_media)),
        )
        .route(
            "/api/media/{media_id}/geolocation",
            r(patch(core::update_geolocation)),
        )
        .route(
            "/api/media/{media_id}/favorite",
            r(patch(core::update_favorite)),
        )
        .route(
            "/api/media/{media_id}/scenes.vtt",
            r(get(scenes::scenes_vtt)),
        )
        .route(
            "/api/media/{media_id}/scenes",
            r(get(scenes::get_scenes).post(scenes::create_scene)),
        )
        .route(
            "/api/media/{media_id}/scenes/{scene_id}",
            r(delete(scenes::delete_scene)),
        )
        .route(
            "/api/media/{media_id}/converted",
            r(get(playback::converted)),
        )
        .route("/api/media/{media_id}/stream", r(get(playback::stream)))
        // api/search.py (`/by-image` is in `read_only_api`)
        .route("/api/search/combined", r(get(search::search_combined)))
        .route("/api/search/scenes", r(get(search::search_scenes)))
        .route("/api/search/person", r(get(search::search_people)))
        .route("/api/search/tags", r(get(search::search_tags)))
}

/// Non-GET routes that only read (`@allow_in_presentation_mode`).
fn read_only_api() -> Router<Arc<AppState>> {
    Router::new().route("/api/search/by-image", post(search::search_by_image))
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
        // Starlette reads bodies of any size (uploads to `/by-image`, …);
        // axum's `Bytes` extractor would stop at 2 MB (F150)
        .layer(axum::extract::DefaultBodyLimit::disable())
        .layer(from_fn_with_state(Arc::new(cors_config), cors))
        .layer(tower_http::catch_panic::CatchPanicLayer::custom(
            |_: Box<dyn std::any::Any + Send>| crate::error::internal_server_error(),
        ))
}
