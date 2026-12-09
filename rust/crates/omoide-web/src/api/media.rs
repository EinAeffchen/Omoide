//! First typed services, ready for the library and detail page ports.
use super::{ApiClient, ApiError, Method, Query};
use omoide_types::{CursorPage, MediaDetail, MediaPreview};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SortOrder {
    #[default]
    Newest,
    Latest,
}

impl SortOrder {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Newest => "newest",
            Self::Latest => "latest",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaCollection {
    Images,
    Videos,
    Favorites,
}

impl ApiClient {
    pub async fn media(
        &self,
        id: i64,
        signal: Option<web_sys::AbortSignal>,
    ) -> Result<MediaDetail, ApiError> {
        self.request(Method::Get, &format!("/api/media/{id}"))
            .abort_signal(signal)
            .read()
            .await
    }

    pub async fn media_page(
        &self,
        collection: MediaCollection,
        cursor: Option<&str>,
        sort: SortOrder,
        signal: Option<web_sys::AbortSignal>,
    ) -> Result<CursorPage<MediaPreview>, ApiError> {
        let path = match collection {
            MediaCollection::Images => "/api/media/images",
            MediaCollection::Videos => "/api/media/videos",
            MediaCollection::Favorites => "/api/media/favorites",
        };
        self.request(Method::Get, path)
            .query(
                Query::default()
                    .optional("cursor", cursor)
                    .push("sort", sort.as_str()),
            )
            .abort_signal(signal)
            .read()
            .await
    }
}
