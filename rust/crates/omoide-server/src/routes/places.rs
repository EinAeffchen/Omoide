//! `app/api/places.py`: reverse-geocoded places by country and city.

use std::sync::Arc;

use axum::Json;
use axum::extract::{RawQuery, State};
use serde::Serialize;

use crate::error::{ApiResult, ValidationItem};
use crate::models::{CursorPage, MediaPreview};
use crate::params::{Checks, QueryMap};
use crate::routes::media::listing::{NEWEST_FIRST, USABLE_COVER, preview_page};
use crate::state::AppState;

/// `PlaceCity`.
#[derive(Debug, Clone, Serialize)]
pub struct PlaceCity {
    pub city: String,
    pub count: i64,
    pub cover_thumbnail: Option<String>,
}

/// `PlaceCountry`.
#[derive(Debug, Clone, Serialize)]
pub struct PlaceCountry {
    pub country: String,
    pub count: i64,
    pub cities: Vec<PlaceCity>,
}

/// `GET /api/places`: cities grouped by country (a missing country is
/// "Unknown"), largest first.
pub async fn list_places(State(state): State<Arc<AppState>>) -> ApiResult<Json<Vec<PlaceCountry>>> {
    let mut c = state.pool().acquire().await?;
    let rows: Vec<(Option<String>, String, i64, Option<String>)> =
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "WITH groups AS (
                 SELECT exifdata.country, exifdata.city, count(*) AS count
                 FROM exifdata JOIN media ON media.id = exifdata.media_id
                 WHERE exifdata.city IS NOT NULL AND media.processing_error IS NULL
                 AND media.missing_since IS NULL GROUP BY exifdata.country, exifdata.city
             )
             SELECT groups.country, groups.city, groups.count,
                 (SELECT media.thumbnail_path FROM media JOIN exifdata
                  ON exifdata.media_id = media.id WHERE exifdata.city = groups.city
                  AND exifdata.country IS groups.country AND {USABLE_COVER}
                  ORDER BY media.created_at DESC, media.id DESC LIMIT 1)
             FROM groups ORDER BY groups.count DESC, groups.country, groups.city"
        )))
        .fetch_all(&mut *c)
        .await?;
    let mut grouped: Vec<(String, Vec<PlaceCity>)> = Vec::new();
    for (country, city, count, cover) in rows {
        let label = country
            .filter(|c| !c.is_empty())
            .unwrap_or_else(|| "Unknown".into());
        let entry = PlaceCity {
            city,
            count,
            cover_thumbnail: cover,
        };
        match grouped.iter_mut().find(|(l, _)| *l == label) {
            Some((_, cities)) => cities.push(entry),
            None => grouped.push((label, vec![entry])),
        }
    }
    let mut out: Vec<PlaceCountry> = grouped
        .into_iter()
        .map(|(country, cities)| PlaceCountry {
            country,
            count: cities.iter().map(|c| c.count).sum(),
            cities,
        })
        .collect();
    // `sorted(..., reverse=True)` is stable
    out.sort_by_key(|p| std::cmp::Reverse(p.count));
    Ok(Json(out))
}

/// `GET /api/places/media?city=&country=&cursor=&limit=50`. `country`
/// "Unknown" means no country.
pub async fn list_place_media(
    State(state): State<Arc<AppState>>,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<CursorPage<MediaPreview>>> {
    let q = QueryMap::parse(query.as_deref());
    let mut checks = Checks::new();
    let city = q.get("city").map(str::to_owned);
    if city.is_none() {
        checks.push(ValidationItem::missing(crate::loc!["query", "city"]));
    }
    let country = q.get("country").map(str::to_owned);
    let cursor = q.get("cursor").map(str::to_owned);
    let limit = checks.query_int_in(&q, "limit", 50, Some(1), Some(200));
    checks.finish()?;
    let (city, limit) = (city.unwrap_or_default(), limit.unwrap_or(50));
    preview_page(
        &state,
        "FROM media JOIN exifdata ON exifdata.media_id = media.id WHERE ",
        |q| {
            q.push("exifdata.city = ")
                .push_bind(city)
                .push(" AND media.processing_error IS NULL AND media.missing_since IS NULL");
            match country.as_deref() {
                Some("Unknown") => {
                    q.push(" AND exifdata.country IS NULL");
                }
                Some(c) if !c.is_empty() => {
                    q.push(" AND exifdata.country = ").push_bind(c.to_owned());
                }
                _ => {}
            }
        },
        &NEWEST_FIRST,
        cursor.as_deref(),
        limit,
        "",
    )
    .await
}
