//! Library/home/selection endpoints; all list payloads use MediaPreview.
use super::{ApiClient, ApiError, Method, Query};
use omoide_types::{
    AlbumCreate, AlbumMediaRequest, AlbumRead, AppSettings, CameraCount, CursorPage, HighlightYear,
    LibraryStats, MediaFolderListing, MediaPreview, MediaRead, MemoryGroup, ProcessingTask,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryQuery {
    pub collection: String,
    pub sort: String,
    pub folder: Option<String>,
    pub camera_make: Option<String>,
    pub camera_model: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub filters: Vec<(String, String)>,
}
impl LibraryQuery {
    pub fn key(&self) -> String {
        serde_json::to_string(self).expect("serializable library query")
    }
    pub fn prefix(&self) -> &str {
        &self.collection
    }
}
impl ApiClient {
    pub async fn library_page(
        &self,
        spec: &LibraryQuery,
        cursor: Option<&str>,
        signal: Option<web_sys::AbortSignal>,
    ) -> Result<CursorPage<MediaPreview>, ApiError> {
        let path = match spec.collection.as_str() {
            "images" => "/api/media/images",
            "videos" => "/api/media/videos",
            "favorites" => "/api/media/favorites",
            _ => "/api/media/",
        };
        let mut query = Query::default()
            .push("sort", &spec.sort)
            .optional("cursor", cursor);
        for (key, value) in &spec.filters {
            query = query.push(key, value);
        }
        if spec.collection == "media" {
            if let Some(folder) = &spec.folder {
                query = query.push_empty("folder", folder).push("recursive", false);
            }
            query = query
                .optional("camera_make", spec.camera_make.as_deref())
                .optional("camera_model", spec.camera_model.as_deref());
        }
        self.request(Method::Get, path)
            .query(query)
            .abort_signal(signal)
            .read()
            .await
    }
    pub async fn media_folders(
        &self,
        parent: Option<&str>,
        signal: Option<web_sys::AbortSignal>,
    ) -> Result<MediaFolderListing, ApiError> {
        self.request(Method::Get, "/api/media/folders")
            .query(Query::default().optional("parent", parent))
            .abort_signal(signal)
            .read()
            .await
    }
    pub async fn cameras(
        &self,
        signal: Option<web_sys::AbortSignal>,
    ) -> Result<Vec<CameraCount>, ApiError> {
        self.request(Method::Get, "/api/stats/cameras")
            .abort_signal(signal)
            .read()
            .await
    }
    pub async fn library_stats(
        &self,
        signal: Option<web_sys::AbortSignal>,
    ) -> Result<LibraryStats, ApiError> {
        self.request(Method::Get, "/api/stats")
            .abort_signal(signal)
            .read()
            .await
    }
    pub async fn home_settings(
        &self,
        signal: Option<web_sys::AbortSignal>,
    ) -> Result<AppSettings, ApiError> {
        self.request(Method::Get, "/api/config/")
            .abort_signal(signal)
            .read()
            .await
    }
    pub async fn memories(
        &self,
        signal: Option<web_sys::AbortSignal>,
    ) -> Result<Vec<MemoryGroup>, ApiError> {
        self.request(Method::Get, "/api/memories")
            .abort_signal(signal)
            .read()
            .await
    }
    pub async fn highlight_years(
        &self,
        signal: Option<web_sys::AbortSignal>,
    ) -> Result<Vec<HighlightYear>, ApiError> {
        self.request(Method::Get, "/api/memories/highlights/years")
            .abort_signal(signal)
            .read()
            .await
    }
    pub async fn highlights(
        &self,
        year: i64,
        signal: Option<web_sys::AbortSignal>,
    ) -> Result<Vec<MediaPreview>, ApiError> {
        self.request(Method::Get, "/api/memories/highlights")
            .query(Query::default().push("year", year).push("limit", 20))
            .abort_signal(signal)
            .read()
            .await
    }
    pub async fn albums(
        &self,
        signal: Option<web_sys::AbortSignal>,
    ) -> Result<Vec<AlbumRead>, ApiError> {
        self.request(Method::Get, "/api/albums")
            .abort_signal(signal)
            .read()
            .await
    }
    pub async fn create_album(&self, name: &str) -> Result<AlbumRead, ApiError> {
        self.request(Method::Post, "/api/albums")
            .json(&AlbumCreate {
                name: name.into(),
                description: None,
            })?
            .read()
            .await
    }
    pub async fn add_to_album(&self, id: i64, media_ids: Vec<i64>) -> Result<AlbumRead, ApiError> {
        self.request(Method::Post, &format!("/api/albums/{id}/media"))
            .json(&AlbumMediaRequest { media_ids })?
            .read()
            .await
    }
    pub async fn favorite(&self, id: i64, is_favorite: bool) -> Result<MediaRead, ApiError> {
        self.request(Method::Patch, &format!("/api/media/{id}/favorite"))
            .json(&serde_json::json!({"is_favorite":is_favorite}))?
            .read()
            .await
    }
    pub async fn rerun_media(
        &self,
        media_ids: Vec<i64>,
        processor_names: Vec<String>,
    ) -> Result<ProcessingTask, ApiError> {
        self.request(Method::Post, "/api/tasks/run_processors_for_media")
            .json(&serde_json::json!({"media_ids":media_ids,"processor_names":processor_names}))?
            .read()
            .await
    }
}
