//! Media detail actions. Reads can be cancelled with their owning tab.
use super::{ApiClient, ApiError, Method, Query};
use omoide_types::{
    CursorPage, ExifData, MediaPreview, PersonRead, ProcessingTask, SceneCreate, SceneRead, Tag,
    TagSimple,
};
use serde_json::{Value, json};

impl ApiClient {
    pub async fn similar_media(
        &self,
        id: i64,
        signal: Option<web_sys::AbortSignal>,
    ) -> Result<Vec<MediaPreview>, ApiError> {
        self.request(Method::Get, &format!("/api/media/{id}/get-similar"))
            .abort_signal(signal)
            .read()
            .await
    }
    pub async fn media_exif(
        &self,
        id: i64,
        signal: Option<web_sys::AbortSignal>,
    ) -> Result<Option<ExifData>, ApiError> {
        self.request(Method::Get, &format!("/api/media/{id}/processors/exif"))
            .abort_signal(signal)
            .read()
            .await
    }
    pub async fn media_scenes(
        &self,
        id: i64,
        signal: Option<web_sys::AbortSignal>,
    ) -> Result<Vec<SceneRead>, ApiError> {
        self.request(Method::Get, &format!("/api/media/{id}/scenes"))
            .abort_signal(signal)
            .read()
            .await
    }
    pub async fn create_scene(&self, id: i64, body: SceneCreate) -> Result<SceneRead, ApiError> {
        self.request(Method::Post, &format!("/api/media/{id}/scenes"))
            .json(&body)?
            .read()
            .await
    }
    pub async fn delete_scene(&self, id: i64, scene: i64) -> Result<(), ApiError> {
        self.request(Method::Delete, &format!("/api/media/{id}/scenes/{scene}"))
            .send::<Value>()
            .await
            .map(|_| ())
    }
    pub async fn detail_action(&self, id: i64, action: &str) -> Result<(), ApiError> {
        self.request(Method::Post, &format!("/api/media/{id}/{action}"))
            .send::<Value>()
            .await
            .map(|_| ())
    }
    pub async fn delete_media(&self, id: i64, file: bool) -> Result<(), ApiError> {
        self.request(
            Method::Delete,
            &format!("/api/media/{id}{}", if file { "/file" } else { "" }),
        )
        .send::<Value>()
        .await
        .map(|_| ())
    }
    pub async fn convert_media(&self, id: i64, mode: &str) -> Result<ProcessingTask, ApiError> {
        self.request(Method::Post, &format!("/api/media/{id}/converter"))
            .json(&json!({"mode":mode}))?
            .read()
            .await
    }
    pub async fn tag_options(
        &self,
        query: &str,
        signal: Option<web_sys::AbortSignal>,
    ) -> Result<Vec<TagSimple>, ApiError> {
        let (path, params) = if query.trim().is_empty() {
            ("/api/tags/", Query::default())
        } else {
            (
                "/api/search/tags",
                Query::default()
                    .push("query", query.trim())
                    .push("limit", 25),
            )
        };
        self.request(Method::Get, path)
            .query(params)
            .abort_signal(signal)
            .read::<CursorPage<TagSimple>>()
            .await
            .map(|p| p.items)
    }
    pub async fn create_tag(&self, name: &str) -> Result<Tag, ApiError> {
        self.request(Method::Post, "/api/tags/")
            .json(&json!({"name":name}))?
            .read()
            .await
    }
    pub async fn media_tag(&self, id: i64, tag: i64, add: bool) -> Result<(), ApiError> {
        self.request(
            if add { Method::Post } else { Method::Delete },
            &format!("/api/tags/media/{id}/{tag}"),
        )
        .send::<Value>()
        .await
        .map(|_| ())
    }
    pub async fn people_options(
        &self,
        name: &str,
        signal: Option<web_sys::AbortSignal>,
    ) -> Result<Vec<PersonRead>, ApiError> {
        self.request(Method::Get, "/api/person/")
            .query(Query::default().push("name", name))
            .abort_signal(signal)
            .read::<CursorPage<PersonRead>>()
            .await
            .map(|p| p.items)
    }
    pub async fn face_action(
        &self,
        action: &str,
        ids: Vec<i64>,
        person: Option<i64>,
        name: Option<String>,
    ) -> Result<(), ApiError> {
        let request = if action == "delete" {
            self.request(Method::Delete, "/api/faces/").query(
                ids.iter()
                    .fold(Query::default(), |q, id| q.push("face_ids", id)),
            )
        } else {
            let mut body = json!({"face_ids":ids});
            if let Some(id) = person {
                body["person_id"] = json!(id);
            }
            if let Some(name) = name {
                body["name"] = json!(name);
            }
            self.request(Method::Post, &format!("/api/faces/{action}"))
                .json(&body)?
        };
        request.send::<Value>().await.map(|_| ())
    }
    pub async fn attach_media(&self, id: i64, person: i64) -> Result<bool, ApiError> {
        self.request(Method::Post, &format!("/api/person/{person}/media"))
            .json(&json!({"media_id":id}))?
            .read::<Value>()
            .await
            .map(|v| v["added"].as_bool().unwrap_or(true))
    }
}
