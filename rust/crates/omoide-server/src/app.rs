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
use axum::middleware::{Next, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use axum::routing::{MethodRouter, any, delete, get, patch, post, put};

use crate::cors::{Cors, cors};
use crate::error::{ApiError, method_not_allowed};
use crate::files;
use crate::presentation;
use crate::routes::media::{
    core, desktop, folders, geotagging, listing, playback, preview, scenes,
};
use crate::routes::person::{appearances, merging, relationships, timeline};
use crate::routes::review::{broken, duplicates, missing, simple};
use crate::routes::{
    albums, clip, config, events, faces, memories, person, places, processors, search, stats, tags,
    tasks, version,
};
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

async fn task_profile_lease(
    State(state): State<Arc<AppState>>,
    request: Request,
    next: Next,
) -> Response {
    let Ok(_lease) = state.profile_gate.try_read() else {
        return ApiError::new(
            axum::http::StatusCode::CONFLICT,
            "Configuration is changing. Retry after it finishes.",
        )
        .into_response();
    };
    next.run(request).await
}

/// Routes behind the presentation guard, in FastAPI's registration order
/// (axum prefers static segments, which gives the same matches here).
fn guarded_api(state: &Arc<AppState>) -> Router<Arc<AppState>> {
    let r = |route| guarded(route, state);
    let task = |route: MethodRouter<Arc<AppState>>| {
        route.route_layer(from_fn_with_state(state.clone(), task_profile_lease))
    };
    Router::new()
        .route(
            "/api/media/{media_id}/preview",
            r(get(preview::get).post(preview::retry)),
        )
        // api/processors.py
        .route(
            "/api/media/{media_id}/processors/{processor_name}",
            r(get(processors::get_processor)),
        )
        .route(
            "/api/media/{media_id}/converter",
            r(task(post(processors::start_conversion))),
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
            r(get(scenes::get_scenes).merge(task(post(scenes::create_scene)))),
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
        // api/person: core, timeline, appearances, merging, relationships
        .route("/api/person/", r(get(person::core::list_persons)))
        .route(
            "/api/person/{person_id}",
            r(get(person::core::get_person)
                .patch(person::core::update_person)
                .delete(person::core::delete_person)),
        )
        .route(
            "/api/person/{person_id}/favorite",
            r(patch(person::core::update_person_favorite)),
        )
        .route(
            "/api/person/{person_id}/profile_face/auto",
            r(post(person::core::auto_profile_face)),
        )
        .route(
            "/api/person/bulk-delete",
            r(post(person::core::delete_persons_bulk)),
        )
        .route(
            "/api/person/{person_id}/timeline",
            r(get(timeline::get_person_timeline)),
        )
        .route(
            "/api/person/{person_id}/events",
            r(post(timeline::create_person_event)),
        )
        .route(
            "/api/person/{person_id}/events/{event_id}",
            r(put(timeline::update_person_event).delete(timeline::delete_person_event)),
        )
        .route(
            "/api/person/{person_id}/suggest-faces",
            r(get(appearances::suggest_faces)),
        )
        .route(
            "/api/person/{person_id}/media/{media_id}/detach",
            r(post(appearances::detach_media_from_person)),
        )
        .route(
            "/api/person/{person_id}/faces",
            r(get(appearances::get_faces)),
        )
        .route(
            "/api/person/{person_id}/media-appearances",
            r(get(appearances::get_appearances)),
        )
        .route(
            "/api/person/{person_id}/export-media",
            r(task(post(appearances::export_person_media))),
        )
        .route(
            "/api/person/{person_id}/media",
            r(post(appearances::add_media_appearance)),
        )
        .route("/api/person/merge", r(post(merging::merge_persons)))
        .route(
            "/api/person/{person_id}/merge-multiple",
            r(post(merging::merge_multiple_persons)),
        )
        .route(
            "/api/person/{person_id}/similarities",
            r(get(merging::get_similarities)),
        )
        .route(
            "/api/person/{person_id}/merge-similar",
            r(post(merging::auto_merge_similar_persons)),
        )
        .route(
            "/api/person/{person_id}/relationships",
            r(get(relationships::get_person_relationships)),
        )
        // api/face.py
        .route("/api/faces/assign", r(post(faces::assign_faces)))
        .route("/api/faces/detach", r(post(faces::detach_faces)))
        .route("/api/faces/", r(delete(faces::delete_faces)))
        .route("/api/faces/orphans", r(get(faces::get_orphans)))
        .route(
            "/api/faces/create_person",
            r(post(faces::create_person_from_faces)),
        )
        // api/tags.py
        .route("/api/tags/", r(get(tags::list_tags).post(tags::create_tag)))
        .route(
            "/api/tags/{tag_id}",
            r(get(tags::get_tag).delete(tags::remove_tag)),
        )
        .route(
            "/api/tags/media/{media_id}/{tag_id}",
            r(post(tags::add_tag_to_media).delete(tags::remove_tag_from_media)),
        )
        .route(
            "/api/tags/person/{person_id}/{tag_id}",
            r(post(tags::add_tag_to_person).delete(tags::remove_tag_from_person)),
        ) // api/tasks.py
        .route(
            "/api/tasks/process_media",
            r(task(post(tasks::start_media_processing))),
        )
        .route(
            "/api/tasks/cluster_persons",
            r(task(post(tasks::start_person_clustering))),
        )
        .route("/api/tasks/scan", r(task(post(tasks::start_scan))))
        .route(
            "/api/tasks/find_duplicates",
            r(task(post(tasks::start_duplicate_detection))),
        )
        .route(
            "/api/tasks/clean_missing_files",
            r(task(post(tasks::start_missing_files_cleanup))),
        )
        .route(
            "/api/tasks/compute_blur_scores",
            r(task(post(tasks::start_blur_scoring))),
        )
        .route(
            "/api/tasks/build_events",
            r(task(post(tasks::start_build_events))),
        )
        .route(
            "/api/tasks/geocode_places",
            r(task(post(tasks::start_geocode_places))),
        )
        .route(
            "/api/tasks/run_processor/{processor_name}",
            r(task(post(tasks::start_single_processor))),
        )
        .route(
            "/api/tasks/run_processors_for_media",
            r(task(post(tasks::start_processors_for_media))),
        )
        .route(
            "/api/tasks/convert_videos",
            r(task(post(tasks::start_convert_videos))),
        )
        .route(
            "/api/tasks/backfill_face_timestamps",
            r(task(post(tasks::start_backfill_face_timestamps))),
        )
        .route(
            "/api/tasks/backfill_face_quality",
            r(task(post(tasks::start_backfill_face_quality))),
        )
        .route(
            "/api/tasks/{task_id}/cancel",
            r(task(post(tasks::cancel_task))),
        )
        .route(
            "/api/tasks/{task_id}/pause",
            r(task(post(tasks::pause_task))),
        )
        .route(
            "/api/tasks/{task_id}/resume",
            r(task(post(tasks::resume_task))),
        )
        .route("/api/tasks/active", r(get(tasks::list_active_tasks)))
        .route("/api/tasks/completed", r(get(tasks::list_completed_tasks)))
        .route(
            "/api/tasks/{task_id}/failures",
            r(get(tasks::get_task_failures_endpoint)),
        )
        .route("/api/tasks/{task_id}", r(get(tasks::get_task)))
        // api/albums.py, api/events.py, api/places.py
        .route(
            "/api/albums",
            r(get(albums::list_albums).post(albums::create_album)),
        )
        .route(
            "/api/albums/{album_id}",
            r(get(albums::get_album)
                .patch(albums::update_album)
                .delete(albums::delete_album)),
        )
        .route(
            "/api/albums/{album_id}/media",
            r(get(albums::list_album_media)
                .post(albums::add_media_to_album)
                .delete(albums::remove_media_from_album)),
        )
        .route("/api/events", r(get(events::list_events)))
        .route(
            "/api/events/{event_id}",
            r(get(events::get_event).patch(events::update_event)),
        )
        .route(
            "/api/events/{event_id}/media",
            r(get(events::list_event_media)),
        )
        .route(
            "/api/events/{event_id}/convert-to-album",
            r(post(events::convert_event_to_album)),
        )
        .route("/api/places", r(get(places::list_places)))
        .route("/api/places/media", r(get(places::list_place_media)))
        // the review pages (api/blur.py, duplicates.py, missing.py, ...)
        .route("/api/blur", r(get(simple::get_blurry_media)))
        .route("/api/blur/resolve", r(post(simple::resolve_blurry)))
        .route("/api/duplicates", r(get(duplicates::get_duplicates)))
        .route(
            "/api/duplicates/stats",
            r(get(duplicates::get_duplicate_stats)),
        )
        .route(
            "/api/duplicates/resolve",
            r(post(duplicates::resolve_duplicate_group)),
        )
        .route("/api/missing/", r(get(missing::list_missing_media)))
        .route("/api/missing/confirm", r(post(missing::confirm_missing)))
        .route("/api/missing/reset", r(post(missing::reset_missing_flags)))
        .route("/api/nopersons", r(get(simple::get_no_persons_media)))
        .route(
            "/api/nopersons/resolve",
            r(post(simple::resolve_no_persons)),
        )
        .route("/api/untagged", r(get(simple::get_untagged_media)))
        .route("/api/untagged/resolve", r(post(simple::resolve_untagged)))
        .route("/api/shortvideos", r(get(simple::get_short_videos)))
        .route(
            "/api/shortvideos/resolve",
            r(post(simple::resolve_short_videos)),
        )
        .route("/api/lowresolution", r(get(simple::get_low_res_media)))
        .route(
            "/api/lowresolution/resolve",
            r(post(simple::resolve_low_res)),
        )
        .route("/api/noexifdate", r(get(simple::get_no_exif_date_media)))
        .route(
            "/api/noexifdate/resolve",
            r(post(simple::resolve_no_exif_date)),
        )
        .route("/api/broken", r(get(broken::list_broken_media)))
        .route("/api/broken/resolve", r(post(broken::resolve_broken)))
        .route("/api/broken/retry", r(post(broken::retry_broken)))
        // main.py
        .route("/api/version/update", r(get(version::get_version_update)))
        // api/stats.py, api/memories.py
        .route("/api/stats", r(get(stats::get_stats)))
        .route("/api/stats/cameras", r(get(stats::list_cameras)))
        .route("/api/memories", r(get(memories::get_memories)))
        .route("/api/memories/highlights", r(get(memories::get_highlights)))
        .route(
            "/api/memories/highlights/years",
            r(get(memories::get_highlight_years)),
        )
        .merge(config_api(state))
}

/// `app/api/config.py`: the router's `Depends(ensure_writable)` closes
/// every method in presentation mode.
fn config_api(state: &Arc<AppState>) -> Router<Arc<AppState>> {
    let w = |route: MethodRouter<Arc<AppState>>| {
        route.route_layer(from_fn_with_state(
            state.clone(),
            presentation::writable_guard,
        ))
    };
    Router::new()
        .route("/api/config/pick-directory", w(get(config::pick_directory)))
        .route(
            "/api/config/reload",
            w(post(config::reload_settings_endpoint)),
        )
        .route(
            "/api/config/",
            w(get(config::get_settings).post(config::save_settings_endpoint)),
        )
        .route(
            "/api/config/ram-model",
            w(get(config::get_ram_model_status)),
        )
        .route("/api/config/clip", w(get(clip::status).post(clip::switch)))
        .route("/api/config/profiles", w(get(config::list_profiles)))
        .route("/api/config/profile-health", w(get(config::profile_health)))
        .route(
            "/api/config/profiles/switch",
            w(post(config::switch_profile)),
        )
        .route(
            "/api/config/profiles/create",
            w(post(config::create_profile)),
        )
        .route(
            "/api/config/profiles/remove",
            w(post(config::remove_profile)),
        )
        .route("/api/config/profiles/add", w(post(config::add_profile)))
}

/// Non-GET routes that only read (`@allow_in_presentation_mode`).
fn read_only_api() -> Router<Arc<AppState>> {
    Router::new().route(
        "/api/search/by-image",
        post(search::search_by_image).layer(axum::extract::DefaultBodyLimit::max(
            search::MAX_IMAGE_REQUEST_BYTES,
        )),
    )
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
