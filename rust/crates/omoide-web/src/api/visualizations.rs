//! Typed data sources shared by the map and person page ports.
use super::{ApiClient, ApiError, Method, Query};
use crate::interop::leaflet::Viewport;
use omoide_types::{MediaLocation, RelationshipGraph};

impl ApiClient {
    pub async fn media_locations(
        &self,
        bounds: Option<Viewport>,
        signal: Option<web_sys::AbortSignal>,
    ) -> Result<Vec<MediaLocation>, ApiError> {
        let mut query = Query::default();
        if let Some(bounds) = bounds {
            query = query
                .push("north", bounds.north)
                .push("south", bounds.south)
                .push("east", bounds.east)
                .push("west", bounds.west);
        }
        self.request(Method::Get, "/api/media/locations")
            .query(query)
            .abort_signal(signal)
            .read()
            .await
    }

    pub async fn person_relationships(
        &self,
        id: i64,
        depth: u8,
        max_nodes: usize,
        signal: Option<web_sys::AbortSignal>,
    ) -> Result<RelationshipGraph, ApiError> {
        self.request(Method::Get, &format!("/api/person/{id}/relationships"))
            .query(
                Query::default()
                    .push("depth", depth.clamp(1, 5))
                    .push("max_nodes", max_nodes.clamp(1, 500)),
            )
            .abort_signal(signal)
            .read()
            .await
    }
}
