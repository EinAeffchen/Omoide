//! Typed search payloads; the generated combined schema has untyped arrays.
use super::{ApiClient, ApiError, Method, Query};
use omoide_types::{CursorPage, MediaPreview, PersonRead, SceneSearchResult, TagSearchHit};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SearchCategory {
    #[default]
    Media,
    Person,
    Tag,
    Scene,
}
impl SearchCategory {
    pub fn parse(value: Option<&str>) -> Self {
        match value {
            Some("person") => Self::Person,
            Some("tag") => Self::Tag,
            Some("scene") => Self::Scene,
            _ => Self::Media,
        }
    }
    pub fn key(self) -> &'static str {
        match self {
            Self::Media => "media",
            Self::Person => "person",
            Self::Tag => "tag",
            Self::Scene => "scene",
        }
    }
}
#[derive(Clone, Debug, PartialEq)]
pub enum SearchItem {
    Media(MediaPreview),
    Person(PersonRead),
    Tag(TagSearchHit),
    Scene(SceneSearchResult),
}
impl SearchItem {
    pub fn id(&self) -> i64 {
        match self {
            Self::Media(v) => v.id,
            Self::Person(v) => v.id,
            Self::Tag(v) => v.tag.id,
            Self::Scene(v) => v.scene_id,
        }
    }
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SearchPage {
    pub items: Vec<SearchItem>,
    pub persons: Vec<PersonRead>,
    pub next_cursor: Option<String>,
}
#[derive(Deserialize)]
struct CombinedPage {
    persons: Vec<PersonRead>,
    media: Vec<MediaPreview>,
    next_cursor: Option<String>,
}

impl ApiClient {
    pub async fn search_page(
        &self,
        category: SearchCategory,
        query: &str,
        order: &str,
        cursor: Option<&str>,
        signal: Option<web_sys::AbortSignal>,
    ) -> Result<SearchPage, ApiError> {
        let params = Query::default()
            .push("query", query)
            .push("limit", 30)
            .optional("cursor", cursor);
        let page = match category {
            SearchCategory::Media => {
                let params = if order == "date" {
                    params.push("order_by", "date")
                } else {
                    params
                };
                let p = self
                    .request(Method::Get, "/api/search/combined")
                    .query(params)
                    .abort_signal(signal)
                    .read::<CombinedPage>()
                    .await?;
                SearchPage {
                    items: p.media.into_iter().map(SearchItem::Media).collect(),
                    persons: p.persons,
                    next_cursor: p.next_cursor,
                }
            }
            SearchCategory::Person => {
                let p = self
                    .request(Method::Get, "/api/search/person")
                    .query(params)
                    .abort_signal(signal)
                    .read::<CursorPage<PersonRead>>()
                    .await?;
                SearchPage {
                    items: p.items.into_iter().map(SearchItem::Person).collect(),
                    next_cursor: p.next_cursor,
                    ..Default::default()
                }
            }
            SearchCategory::Tag => {
                let p = self
                    .request(Method::Get, "/api/search/tags")
                    .query(params.push("sort", order))
                    .abort_signal(signal)
                    .read::<CursorPage<TagSearchHit>>()
                    .await?;
                SearchPage {
                    items: p.items.into_iter().map(SearchItem::Tag).collect(),
                    next_cursor: p.next_cursor,
                    ..Default::default()
                }
            }
            SearchCategory::Scene => {
                let p = self
                    .request(Method::Get, "/api/search/scenes")
                    .query(params)
                    .abort_signal(signal)
                    .read::<CursorPage<SceneSearchResult>>()
                    .await?;
                SearchPage {
                    items: p.items.into_iter().map(SearchItem::Scene).collect(),
                    next_cursor: p.next_cursor,
                    ..Default::default()
                }
            }
        };
        Ok(page)
    }
    pub async fn image_search(
        &self,
        file: web_sys::File,
        signal: Option<web_sys::AbortSignal>,
    ) -> Result<Vec<MediaPreview>, ApiError> {
        let form = web_sys::FormData::new().map_err(|_| ApiError::http(0, ""))?;
        form.append_with_blob_and_filename("file", &file, &file.name())
            .map_err(|_| ApiError::http(0, ""))?;
        self.request(Method::Post, "/api/search/by-image")
            .form(form)
            .abort_signal(signal)
            .read()
            .await
    }
    pub async fn delete_tag(&self, id: i64) -> Result<(), ApiError> {
        self.request(Method::Delete, &format!("/api/tags/{id}"))
            .send::<serde_json::Value>()
            .await
            .map(|_| ())
    }
    pub async fn person_favorite(&self, id: i64, value: bool) -> Result<(), ApiError> {
        self.request(Method::Patch, &format!("/api/person/{id}/favorite"))
            .json(&serde_json::json!({"is_favorite":value}))?
            .send::<serde_json::Value>()
            .await
            .map(|_| ())
    }
}
