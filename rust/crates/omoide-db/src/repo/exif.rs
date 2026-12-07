//! `exifdata` rows as the EXIF processor writes them.

use super::sa_datetime;
use chrono::NaiveDateTime;
use sqlx::SqliteConnection;

/// The extracted fields of an `ExifData` row (all `None`: the marker row).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ExifFields {
    pub make: Option<String>,
    pub model: Option<String>,
    pub timestamp: Option<NaiveDateTime>,
    pub iso: Option<i64>,
    pub exposure_time: Option<String>,
    pub aperture: Option<String>,
    pub focal_length: Option<f64>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
}

/// A row kept by `reset_for_media` for its manual location.
#[derive(Debug, Clone, PartialEq)]
pub struct ManualLocation {
    pub lat: Option<f64>,
    pub lon: Option<f64>,
}

/// `_has_record`: an extracted row exists.
pub async fn has_extracted(c: &mut SqliteConnection, media_id: i64) -> sqlx::Result<bool> {
    let row: Option<i64> =
        sqlx::query_scalar("SELECT id FROM exifdata WHERE media_id = ? AND extracted IS 1 LIMIT 1")
            .bind(media_id)
            .fetch_optional(c)
            .await?;
    Ok(row.is_some())
}

/// `_take_pending_manual_row`: removes and returns the first row kept for
/// re-extraction (`extracted` false).
pub async fn take_pending_manual(
    c: &mut SqliteConnection,
    media_id: i64,
) -> sqlx::Result<Option<ManualLocation>> {
    let row: Option<(i64, Option<f64>, Option<f64>)> = sqlx::query_as(
        "SELECT id, lat, lon FROM exifdata WHERE media_id = ? AND extracted IS 0 LIMIT 1",
    )
    .bind(media_id)
    .fetch_optional(&mut *c)
    .await?;
    let Some((id, lat, lon)) = row else {
        return Ok(None);
    };
    sqlx::query("DELETE FROM exifdata WHERE id = ?")
        .bind(id)
        .execute(c)
        .await?;
    Ok(Some(ManualLocation { lat, lon }))
}

/// `session.add(ExifData(media_id=…, **fields))`: column defaults
/// `location_set_manually = 0`, `extracted = 1`.
pub async fn insert(c: &mut SqliteConnection, media_id: i64, f: &ExifFields) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO exifdata (media_id, make, model, timestamp, iso, exposure_time, aperture, \
         focal_length, lat, lon, city, country, location_set_manually, extracted) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, NULL, 0, 1)",
    )
    .bind(media_id)
    .bind(&f.make)
    .bind(&f.model)
    .bind(f.timestamp.map(sa_datetime))
    .bind(f.iso)
    .bind(&f.exposure_time)
    .bind(&f.aperture)
    .bind(f.focal_length)
    .bind(f.lat)
    .bind(f.lon)
    .execute(c)
    .await?;
    Ok(())
}

/// `_restore_manual_location`: the hand-set location wins over file GPS
/// on the media's first row (a new row when there is none).
pub async fn restore_manual_location(
    c: &mut SqliteConnection,
    media_id: i64,
    manual: &ManualLocation,
) -> sqlx::Result<()> {
    let id: Option<i64> = sqlx::query_scalar("SELECT id FROM exifdata WHERE media_id = ? LIMIT 1")
        .bind(media_id)
        .fetch_optional(&mut *c)
        .await?;
    if id.is_none() {
        insert(&mut *c, media_id, &ExifFields::default()).await?;
    }
    sqlx::query(
        "UPDATE exifdata SET lat = ?, lon = ?, location_set_manually = 1, extracted = 1 \
         WHERE id = (SELECT id FROM exifdata WHERE media_id = ? LIMIT 1)",
    )
    .bind(manual.lat)
    .bind(manual.lon)
    .bind(media_id)
    .execute(c)
    .await?;
    Ok(())
}

/// `ExifProcessor.reset_for_media`: a row with a manual location is kept
/// and marked for re-extraction, any other first row is deleted.
pub async fn reset_for_media(c: &mut SqliteConnection, media_id: i64) -> sqlx::Result<()> {
    let row: Option<(i64, bool)> =
        sqlx::query_as("SELECT id, location_set_manually FROM exifdata WHERE media_id = ? LIMIT 1")
            .bind(media_id)
            .fetch_optional(&mut *c)
            .await?;
    match row {
        None => {}
        Some((id, true)) => {
            sqlx::query("UPDATE exifdata SET extracted = 0 WHERE id = ?")
                .bind(id)
                .execute(c)
                .await?;
        }
        Some((id, false)) => {
            sqlx::query("DELETE FROM exifdata WHERE id = ?")
                .bind(id)
                .execute(c)
                .await?;
        }
    }
    Ok(())
}

/// `ExifProcessor.get_pending_condition()`.
pub const PENDING_CONDITION: &str =
    "media.id NOT IN (SELECT exifdata.media_id FROM exifdata WHERE exifdata.extracted IS 1)";
