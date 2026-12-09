//! Browser-only rendering islands. Rust owns data and navigation; JS owns the
//! children of each empty host and releases its listeners on unmount.
mod canvas;
pub mod demo;
pub mod g6;
pub mod leaflet;

use serde::Deserialize;

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RendererEvent {
    Ready,
    Error {
        message: String,
    },
    View {
        north: f64,
        south: f64,
        east: f64,
        west: f64,
        zoom: f64,
    },
    MapClick {
        latitude: f64,
        longitude: f64,
    },
    MarkerDrag {
        latitude: f64,
        longitude: f64,
    },
    MediaClick {
        id: i64,
    },
    PersonClick {
        id: i64,
    },
}

/// Encode path segments, preserving thumbnail subdirectories and Unicode.
pub fn thumbnail_url(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    let encoded = normalized
        .split('/')
        .map(|part| {
            form_urlencoded::byte_serialize(part.as_bytes())
                .collect::<String>()
                .replace('+', "%20")
        })
        .collect::<Vec<_>>()
        .join("/");
    format!("/thumbnails/{encoded}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumbnail_paths_are_encoded_without_becoming_external_urls() {
        assert_eq!(
            thumbnail_url("2026/旅行 & #1.jpg"),
            "/thumbnails/2026/%E6%97%85%E8%A1%8C%20%26%20%231.jpg"
        );
        assert_eq!(
            thumbnail_url("https://example.org/a"),
            "/thumbnails/https%3A//example.org/a"
        );
    }
}
