//! Responses of the operations FastAPI documents without a response model:
//! the routes return plain dicts (or ORM rows). Written from the Python
//! handlers and checked against the recorded responses (P0-3).
//!
//! The key order of these dicts is not part of the contract: several are
//! built differently per branch (`ram_model_status`) or are ORM rows whose
//! `__dict__` order depends on load order (PLAN.md §16 F38).

use serde::{Deserialize, Serialize};

use crate::PyDateTime;

/// One search result with counts and a bounded set of collage previews.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TagSearchHit {
    #[serde(flatten)]
    pub tag: crate::TagRead,
    pub media_count: usize,
    pub person_count: usize,
}

impl From<crate::TagRead> for TagSearchHit {
    fn from(tag: crate::TagRead) -> Self {
        Self {
            media_count: tag.media.len(),
            person_count: tag.persons.len(),
            tag,
        }
    }
}

/// `{"status": "deleted"}` (`DELETE /api/albums/{id}`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatusResponse {
    pub status: String,
}

/// `{"message": "..."}` (face assign/detach/delete, person media detach).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MessageResponse {
    pub message: String,
}

/// `{"removed": n}` (the `/resolve` endpoints of the review pages).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RemovedResponse {
    pub removed: i64,
}

/// `POST /api/duplicates/resolve`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DuplicateResolveResponse {
    pub message: String,
    pub skipped_read_only: i64,
}

/// `POST /api/person/{id}/media`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AddMediaAppearanceResponse {
    pub person_id: i64,
    pub media_id: i64,
    pub added: bool,
}

/// `GET /api/config/pick-directory` (`""` = dialog cancelled).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PickDirectoryResponse {
    pub path: String,
}

/// One `bootstrap.yaml` profile entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProfileEntry {
    pub name: String,
    pub path: String,
}

/// `GET /api/config/profiles`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProfilesResponse {
    pub active_path: String,
    pub profiles: Vec<ProfileEntry>,
}

/// `GET /api/config/profile-health`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProfileHealth {
    pub active_path: String,
    pub active_exists: bool,
    pub has_db: bool,
    pub has_thumbs: bool,
}

/// `GET /api/config/ram-model` (`app.ram_models.ram_model_status`).
/// `status`: disabled | idle | downloading | ready | error;
/// `mode`: automatic | custom. The byte counts exist only for automatic mode.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RamModelStatus {
    pub status: String,
    pub mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub downloaded_bytes: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_bytes: Option<i64>,
    pub error: Option<String>,
}

/// `GET /api/version/update`: disabled (no `update_check_repo`) or the
/// result of a release check.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum VersionUpdate {
    Checked(UpdateInfo),
    Disabled(UpdateCheckDisabled),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UpdateCheckDisabled {
    pub update_check_enabled: bool,
    pub current_version: String,
}

/// `app.services.releases.get_latest_release_info`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UpdateInfo {
    pub update_check_enabled: bool,
    pub repo: String,
    pub current_version: String,
    pub latest_tag: Option<String>,
    pub latest_version: Option<String>,
    pub update_available: bool,
    pub release_url: Option<String>,
    pub published_at: Option<String>,
    /// tz-aware UTC `isoformat()`, e.g. `2026-12-06T13:25:13.766000+00:00`.
    pub checked_at: String,
    pub error: Option<String>,
}

/// `models.ExifData`: `GET /api/media/{id}/processors/exif` (`null` when the
/// media has no EXIF row).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExifData {
    pub id: i64,
    pub media_id: i64,
    pub make: Option<String>,
    pub model: Option<String>,
    pub timestamp: Option<PyDateTime>,
    pub iso: Option<i64>,
    pub exposure_time: Option<String>,
    pub aperture: Option<String>,
    pub focal_length: Option<f64>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub location_set_manually: bool,
    pub extracted: bool,
    pub city: Option<String>,
    pub country: Option<String>,
}

/// `GET /api/media/{id}/processors/blur`: `{}` until the score exists.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlurOutput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub laplacian_score: Option<f64>,
}

/// `{}`: what `POST /api/tasks/{id}/cancel` returns. The route returns the
/// ORM row after the commit expired it, so it serializes empty (F39).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct EmptyObject {}
