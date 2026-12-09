//! `GET /api/version/update` (`app/main.py::get_version_update`): the
//! latest release of `general.update_check_repo`, when one is configured.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use serde_json::{Value, json};

use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

pub async fn get_version_update(State(state): State<Arc<AppState>>) -> ApiResult<Json<Value>> {
    let settings = state.settings();
    let g = &settings.general;
    let Some(repo) = g.update_check_repo.clone().filter(|r| !r.is_empty()) else {
        return Ok(Json(json!({
            "update_check_enabled": false,
            "current_version": state.version,
        })));
    };
    let version = state.version.clone();
    let (minutes, timeout) = (g.update_check_cache_minutes, g.update_check_timeout_seconds);
    let info = tokio::task::spawn_blocking(move || {
        crate::releases::get_latest_release_info(&repo, &version, minutes, timeout)
    })
    .await
    .map_err(ApiError::internal)?;
    Ok(Json(info))
}
