//! Writes back what `app/xmp.py::import_sidecar` changed on a media: its
//! own XMP fields, the tags the sidecar adds or takes away, and the
//! location on its `ExifData`.

use super::tagging::tag_id_or_create;
use sqlx::SqliteConnection;

/// The location fields an import sets (`ExifData`).
#[derive(Debug, Clone, PartialEq)]
pub struct XmpLocation {
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub city: Option<String>,
    pub country: Option<String>,
    pub location_set_manually: bool,
}

/// The result of one import.
#[derive(Debug, Clone, PartialEq)]
pub struct XmpImport {
    pub rating: Option<i64>,
    pub is_favorite: bool,
    pub label: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    /// JSON text (`json.dumps` of the new `xmp_state`).
    pub xmp_state: String,
    /// Tag names whose link is removed.
    pub removed_tags: Vec<String>,
    /// Tag names linked, in order (tags are created when missing).
    pub added_tags: Vec<String>,
    /// The media's `ExifData` after the import; `None` leaves it alone.
    pub location: Option<XmpLocation>,
}

pub async fn apply_import(
    c: &mut SqliteConnection,
    media_id: i64,
    imp: &XmpImport,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE media SET rating = ?, is_favorite = ?, label = ?, title = ?, description = ?, \
         xmp_state = ? WHERE id = ?",
    )
    .bind(imp.rating)
    .bind(imp.is_favorite)
    .bind(&imp.label)
    .bind(&imp.title)
    .bind(&imp.description)
    .bind(&imp.xmp_state)
    .bind(media_id)
    .execute(&mut *c)
    .await?;
    for name in &imp.removed_tags {
        sqlx::query(
            "DELETE FROM mediataglink WHERE media_id = ? AND tag_id IN \
             (SELECT id FROM tag WHERE name = ?)",
        )
        .bind(media_id)
        .bind(name)
        .execute(&mut *c)
        .await?;
    }
    for name in &imp.added_tags {
        let tag_id = tag_id_or_create(&mut *c, name).await?;
        sqlx::query("INSERT OR IGNORE INTO mediataglink (media_id, tag_id) VALUES (?, ?)")
            .bind(media_id)
            .bind(tag_id)
            .execute(&mut *c)
            .await?;
    }
    if let Some(loc) = &imp.location {
        let existing: Option<i64> =
            sqlx::query_scalar("SELECT id FROM exifdata WHERE media_id = ? ORDER BY id LIMIT 1")
                .bind(media_id)
                .fetch_optional(&mut *c)
                .await?;
        match existing {
            Some(id) => {
                sqlx::query(
                    "UPDATE exifdata SET lat = ?, lon = ?, city = ?, country = ?, \
                     location_set_manually = ? WHERE id = ?",
                )
                .bind(loc.lat)
                .bind(loc.lon)
                .bind(&loc.city)
                .bind(&loc.country)
                .bind(loc.location_set_manually)
                .bind(id)
                .execute(&mut *c)
                .await?;
            }
            // `ExifData(media_id=…, extracted=False)`: the EXIF processor
            // still runs and keeps the manual location.
            None => {
                sqlx::query(
                    "INSERT INTO exifdata (media_id, lat, lon, city, country, \
                     location_set_manually, extracted) VALUES (?, ?, ?, ?, ?, ?, 0)",
                )
                .bind(media_id)
                .bind(loc.lat)
                .bind(loc.lon)
                .bind(&loc.city)
                .bind(&loc.country)
                .bind(loc.location_set_manually)
                .execute(&mut *c)
                .await?;
            }
        }
    }
    Ok(())
}
