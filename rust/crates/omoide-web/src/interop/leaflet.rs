//! Leaflet viewport, clusters and an optional draggable editor marker.
use super::{
    RendererEvent,
    canvas::{Canvas, Kind},
};
use dioxus::prelude::*;
use omoide_types::MediaLocation;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Coordinate {
    pub latitude: f64,
    pub longitude: f64,
}
impl Coordinate {
    pub fn is_valid(self) -> bool {
        self.latitude.is_finite()
            && self.longitude.is_finite()
            && (-90.0..=90.0).contains(&self.latitude)
            && (-180.0..=180.0).contains(&self.longitude)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Viewport {
    pub north: f64,
    pub south: f64,
    pub east: f64,
    pub west: f64,
    pub zoom: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct MapOptions {
    pub center: Coordinate,
    pub zoom: f64,
    /// None disables tiles (offline demos/tests); defaults to OpenStreetMap.
    pub tile_url: Option<String>,
    pub tile_attribution: String,
    pub selection: Option<Coordinate>,
    pub editable: bool,
    /// Change to explicitly fit the current locations, without resetting on updates.
    pub fit_revision: u32,
    pub fit_bounds: Option<Viewport>,
}
impl Default for MapOptions {
    fn default() -> Self {
        Self {
            center: Coordinate {
                latitude: 20.0,
                longitude: 0.0,
            },
            zoom: 2.0,
            tile_url: Some("https://{s}.tile.openstreetmap.org/{z}/{x}/{y}.png".into()),
            tile_attribution: "© OpenStreetMap contributors".into(),
            selection: None,
            editable: false,
            fit_revision: 0,
            fit_bounds: None,
        }
    }
}

#[component]
pub fn LeafletMap(
    locations: Vec<MediaLocation>,
    #[props(default)] options: MapOptions,
    #[props(default)] onevent: EventHandler<RendererEvent>,
) -> Element {
    #[derive(Serialize)]
    struct Data {
        locations: Vec<MediaLocation>,
        options: MapOptions,
    }
    let locations = locations
        .into_iter()
        .filter(|p| {
            Coordinate {
                latitude: p.latitude,
                longitude: p.longitude,
            }
            .is_valid()
        })
        .map(|mut point| {
            point.thumbnail = super::thumbnail_url(&point.thumbnail);
            point
        })
        .collect();
    let payload = serde_json::to_string(&Data { locations, options }).unwrap_or_default();
    rsx! { Canvas { kind: Kind::Map, payload, label: crate::i18n::t("Media locations"), onevent } }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn coordinates_reject_nonfinite_and_out_of_range_values() {
        assert!(
            Coordinate {
                latitude: -90.0,
                longitude: 180.0
            }
            .is_valid()
        );
        for (latitude, longitude) in [
            (f64::NAN, 0.0),
            (0.0, f64::INFINITY),
            (91.0, 0.0),
            (0.0, -181.0),
        ] {
            assert!(
                !Coordinate {
                    latitude,
                    longitude
                }
                .is_valid()
            );
        }
    }
}
