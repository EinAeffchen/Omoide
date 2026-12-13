//! `app/api/person/timeline.py`: a person's dated media and life events.

use std::collections::HashMap;
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path as UrlPath, RawQuery, State};
use axum::http::HeaderMap;
use axum::response::Response;
use chrono::NaiveDate;
use serde::Serialize;
use sqlx::{QueryBuilder, Sqlite};

use super::{PERSON_MEDIA_IDS, person_exists, person_not_found};
use crate::body::Body;
use crate::error::{ApiError, ApiResult};
use crate::models::{MEDIA_COLUMNS, MediaPreview, MediaRow, rows_by_ids};
use crate::params::{Checks, QueryMap};
use crate::pyjson::{py_dt, utc_dt};
use crate::routes::no_content;
use crate::routes::search::{more_than, py_head};
use crate::state::AppState;

/// The `timelineevent` table (`TimelineEvent`).
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct TimelineEvent {
    pub id: i64,
    pub title: String,
    pub description: Option<String>,
    pub event_date: String,
    pub recurrence: Option<String>,
    pub person_id: i64,
}

/// `TimelineEventBase`: the event inside a timeline item.
#[derive(Debug, Clone, Serialize)]
pub struct TimelineEventBase {
    pub id: Option<i64>,
    pub title: String,
    pub description: Option<String>,
    pub event_date: String,
    pub recurrence: Option<String>,
}

impl From<&TimelineEvent> for TimelineEventBase {
    fn from(e: &TimelineEvent) -> TimelineEventBase {
        TimelineEventBase {
            id: Some(e.id),
            title: e.title.clone(),
            description: e.description.clone(),
            event_date: e.event_date.clone(),
            recurrence: e.recurrence.clone(),
        }
    }
}

/// `TimelineMediaItem | TimelineEventItem`.
#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum TimelineItem {
    Media {
        date: String,
        items: MediaPreview,
    },
    Event {
        date: String,
        event: TimelineEventBase,
    },
}

/// `TimelinePage`.
#[derive(Debug, Serialize)]
pub struct TimelinePage {
    pub items: Vec<TimelineItem>,
    pub next_cursor: Option<String>,
}

const EVENT_COLUMNS: &str = "timelineevent.id, timelineevent.title, timelineevent.description, \
     timelineevent.event_date, timelineevent.recurrence, timelineevent.person_id";

/// Python 3.13's `date.fromisoformat`: `YYYY-MM-DD`, `YYYYMMDD` and ISO
/// week dates.
fn date_fromisoformat(s: &str) -> Option<NaiveDate> {
    ["%Y-%m-%d", "%Y%m%d", "%G-W%V-%u", "%GW%V%u"]
        .iter()
        .find_map(|f| NaiveDate::parse_from_str(s, f).ok())
        .filter(|_| s.is_ascii() && (s.len() == 10 || s.len() == 8 || s.len() == 7))
}

type TimelineCursor = (Option<String>, Option<&'static str>, Option<i64>);

fn parse_cursor(value: Option<&str>) -> ApiResult<TimelineCursor> {
    let Some(value) = value.filter(|value| !value.is_empty()) else {
        return Ok((None, None, None));
    };
    if value.starts_with("v1|") {
        let parts: Vec<_> = value.split('|').collect();
        let invalid = || ApiError::bad_request("Invalid timeline cursor.");
        if parts.len() != 4 {
            return Err(invalid());
        }
        let date = date_fromisoformat(parts[1]).ok_or_else(invalid)?;
        if date.to_string() != parts[1] {
            return Err(invalid());
        }
        let kind = match parts[2] {
            "media" => "media",
            "event" => "event",
            _ => return Err(invalid()),
        };
        let id = parts[3].parse::<i64>().map_err(|_| invalid())?;
        return Ok((Some(date.to_string()), Some(kind), Some(id)));
    }
    let date = date_fromisoformat(value)
        .ok_or_else(|| ApiError::bad_request("Invalid cursor format. Use YYYY-MM-DD."))?;
    Ok((Some(date.to_string()), None, None))
}

fn media_preview(r: MediaRow) -> MediaPreview {
    MediaPreview {
        id: r.id,
        filename: r.filename,
        duration: r.duration,
        width: r.width,
        height: r.height,
        views: r.views,
        path: r.path,
        inserted_at: utc_dt(&r.inserted_at),
        created_at: py_dt(&r.created_at),
        thumbnail_path: r.thumbnail_path,
        size: r.size,
        is_favorite: r.is_favorite,
    }
}

enum Entry {
    Media(Box<MediaRow>),
    Event(TimelineEventBase),
}

impl Entry {
    /// `created_at.date()` / `event_date`.
    fn date(&self) -> String {
        match self {
            Entry::Media(m) => m.created_at.get(..10).unwrap_or(&m.created_at).to_string(),
            Entry::Event(e) => e.event_date.clone(),
        }
    }
}

/// `GET /api/person/{person_id}/timeline?cursor=&limit=`: media (by capture
/// day), one-time events and yearly occurrences, newest first. A compound
/// day/type/id cursor continues within a day; legacy date cursors remain valid.
pub async fn get_person_timeline(
    State(state): State<Arc<AppState>>,
    UrlPath(person_id): UrlPath<String>,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<TimelinePage>> {
    let q = QueryMap::parse(query.as_deref());
    let mut checks = Checks::new();
    let person_id = checks.path_int("person_id", &person_id);
    let cursor = q.get("cursor").map(str::to_owned);
    let limit = checks.query_int(&q, "limit");
    checks.finish()?;
    let (person_id, limit) = (person_id.unwrap_or_default(), limit.unwrap_or(1000));

    let (before, before_kind, before_id) = parse_cursor(cursor.as_deref())?;
    // Project recurrence before LIMIT, otherwise splitting a day repeats its
    // yearly events and a gap between anchor pages can omit an occurrence.
    // Date/type/ID uniquely orders media and event IDs even when IDs overlap.
    let sql = format!(
        "WITH RECURSIVE base AS (SELECT media.id AS item_id, date(media.created_at) AS timeline_date, \
         'media' AS item_type FROM media WHERE media.id IN (SELECT DISTINCT anon_1.media_id \
         FROM ({PERSON_MEDIA_IDS}) AS anon_1) AND media.created_at IS NOT NULL UNION ALL \
         SELECT timelineevent.id AS item_id, timelineevent.event_date AS timeline_date, \
         'event' AS item_type FROM timelineevent WHERE timelineevent.person_id = ?1 \
         AND timelineevent.recurrence IS NULL), \
         bounds AS (SELECT min(timeline_date) AS oldest, max(timeline_date) AS newest FROM base), \
         years(year) AS (SELECT CAST(strftime('%Y', oldest) AS INTEGER) FROM bounds \
           WHERE oldest IS NOT NULL UNION ALL \
           SELECT year + 1 FROM years, bounds WHERE year < CAST(strftime('%Y', newest) AS INTEGER)), \
         occurrences AS (SELECT timelineevent.id AS item_id, \
           printf('%04d-%s', years.year, substr(timelineevent.event_date, 6)) AS timeline_date, \
           'event' AS item_type FROM timelineevent CROSS JOIN years \
           WHERE timelineevent.person_id = ?1 AND timelineevent.recurrence = 'yearly'), \
         timeline AS (SELECT * FROM base UNION ALL SELECT occurrences.* FROM occurrences, bounds \
           WHERE occurrences.timeline_date BETWEEN bounds.oldest AND bounds.newest \
           AND date(occurrences.timeline_date, '+0 days') = occurrences.timeline_date) \
         SELECT timeline.item_id, timeline.timeline_date AS timeline_date, timeline.item_type \
         FROM timeline WHERE (?2 IS NULL OR timeline_date < ?2 OR \
           (?3 IS NOT NULL AND timeline_date = ?2 AND (item_type, item_id) < (?3, ?4))) \
         ORDER BY timeline_date DESC, item_type DESC, item_id DESC LIMIT ?5"
    );
    let mut c = state.pool().acquire().await?;
    let rows = sqlx::query_as::<_, (i64, Option<String>, String)>(sqlx::AssertSqlSafe(sql))
        .bind(person_id)
        .bind(before)
        .bind(before_kind)
        .bind(before_id)
        .bind(limit.saturating_add(1))
        .fetch_all(&mut *c)
        .await?;
    let has_next = more_than(rows.len(), limit);
    let page = &rows[..py_head(rows.len(), limit)];
    let Some(last) = page.last() else {
        return Ok(Json(TimelinePage {
            items: Vec::new(),
            next_cursor: None,
        }));
    };
    let Some(last_date) = last.1.as_deref().and_then(date_fromisoformat) else {
        return Err(ApiError::internal("timeline date is not a date"));
    };
    let next_cursor = has_next.then(|| format!("v1|{last_date}|{}|{}", last.2, last.0));

    let ids_of =
        |kind: &str| -> Vec<i64> { page.iter().filter(|r| r.2 == kind).map(|r| r.0).collect() };
    let media: Vec<MediaRow> = rows_by_ids(
        &mut c,
        &format!("SELECT {MEDIA_COLUMNS} FROM media"),
        "media.id",
        &ids_of("media"),
    )
    .await?;
    let events: Vec<TimelineEvent> = rows_by_ids(
        &mut c,
        &format!("SELECT {EVENT_COLUMNS} FROM timelineevent"),
        "timelineevent.id",
        &ids_of("event"),
    )
    .await?;
    let mut media: HashMap<i64, MediaRow> = media.into_iter().map(|m| (m.id, m)).collect();
    let events: HashMap<i64, TimelineEvent> = events.into_iter().map(|e| (e.id, e)).collect();
    let entries: Vec<Entry> = page
        .iter()
        .filter_map(|(id, date, kind)| match kind.as_str() {
            "media" => media.remove(id).map(|m| Entry::Media(Box::new(m))),
            "event" => events.get(id).map(|e| {
                let mut event = TimelineEventBase::from(e);
                if let Some(date) = date {
                    event.event_date = date.clone();
                }
                Entry::Event(event)
            }),
            _ => None,
        })
        .collect();

    let items = entries
        .into_iter()
        .map(|e| {
            let date = e.date();
            match e {
                Entry::Media(m) => TimelineItem::Media {
                    date,
                    items: media_preview(*m),
                },
                Entry::Event(event) => TimelineItem::Event { date, event },
            }
        })
        .collect();
    Ok(Json(TimelinePage { items, next_cursor }))
}

/// The `TimelineEventCreate`/`TimelineEventUpdate` fields a body sets.
struct EventFields {
    title: Option<Option<String>>,
    description: Option<Option<String>>,
    event_date: Option<Option<String>>,
    recurrence: Option<Option<String>>,
}

async fn event_by_id(
    c: &mut sqlx::SqliteConnection,
    event_id: i64,
) -> sqlx::Result<Option<TimelineEvent>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {EVENT_COLUMNS} FROM timelineevent WHERE timelineevent.id = ?"
    )))
    .bind(event_id)
    .fetch_optional(c)
    .await
}

/// `POST /api/person/{person_id}/events` (`TimelineEventCreate`).
pub async fn create_person_event(
    State(state): State<Arc<AppState>>,
    UrlPath(person_id): UrlPath<String>,
    headers: HeaderMap,
    bytes: Bytes,
) -> ApiResult<Json<TimelineEvent>> {
    let mut checks = Checks::new();
    let person_id = checks.path_int("person_id", &person_id);
    let body = Body::parse(&headers, &bytes, &mut checks)?;
    let id = body.opt_int(&mut checks, "id");
    let title = body.str(&mut checks, "title");
    let description = body.opt_str(&mut checks, "description");
    let event_date = body.date(&mut checks, "event_date");
    let recurrence = body.opt_str(&mut checks, "recurrence");
    checks.finish()?;
    let person_id = person_id.unwrap_or_default();
    let mut c = state.pool().begin_with("BEGIN IMMEDIATE").await?;
    if !person_exists(&mut c, person_id).await? {
        return Err(person_not_found());
    }
    let new_id: i64 = sqlx::query_scalar(
        "INSERT INTO timelineevent (id, title, description, event_date, recurrence, person_id) \
         VALUES (?, ?, ?, ?, ?, ?) RETURNING id",
    )
    .bind(id.flatten())
    .bind(title)
    .bind(description.flatten())
    .bind(event_date)
    .bind(recurrence.flatten())
    .bind(person_id)
    .fetch_one(&mut *c)
    .await?;
    let event = event_by_id(&mut c, new_id)
        .await?
        .ok_or_else(|| ApiError::internal("new event vanished"))?;
    c.commit().await?;
    Ok(Json(event))
}

/// `PUT /api/person/{person_id}/events/{event_id}` (`TimelineEventUpdate`):
/// only the fields the body sets change.
pub async fn update_person_event(
    State(state): State<Arc<AppState>>,
    UrlPath((person_id, event_id)): UrlPath<(String, String)>,
    headers: HeaderMap,
    bytes: Bytes,
) -> ApiResult<Json<TimelineEvent>> {
    let mut checks = Checks::new();
    let person_id = checks.path_int("person_id", &person_id);
    let event_id = checks.path_int("event_id", &event_id);
    let body = Body::parse(&headers, &bytes, &mut checks)?;
    let set = |name: &str| body.has(name);
    let fields = EventFields {
        title: body.opt_str(&mut checks, "title").filter(|_| set("title")),
        description: body
            .opt_str(&mut checks, "description")
            .filter(|_| set("description")),
        event_date: body
            .opt_date(&mut checks, "event_date")
            .filter(|_| set("event_date")),
        recurrence: body
            .opt_str(&mut checks, "recurrence")
            .filter(|_| set("recurrence")),
    };
    checks.finish()?;
    let (person_id, event_id) = (person_id.unwrap_or_default(), event_id.unwrap_or_default());
    let mut c = state.pool().begin_with("BEGIN IMMEDIATE").await?;
    if !person_exists(&mut c, person_id).await? {
        return Err(person_not_found());
    }
    let event = event_by_id(&mut c, event_id).await?;
    if event.is_none_or(|e| e.person_id != person_id) {
        return Err(ApiError::not_found("Event not found"));
    }
    let updates = [
        ("title", fields.title),
        ("description", fields.description),
        ("event_date", fields.event_date),
        ("recurrence", fields.recurrence),
    ];
    if updates.iter().any(|(_, v)| v.is_some()) {
        let mut q = QueryBuilder::<Sqlite>::new("UPDATE timelineevent SET ");
        let mut sets = q.separated(", ");
        for (column, value) in updates {
            if let Some(value) = value {
                sets.push(format!("{column}=")).push_bind_unseparated(value);
            }
        }
        q.push(" WHERE timelineevent.id = ").push_bind(event_id);
        q.build().execute(&mut *c).await?;
    }
    let event = event_by_id(&mut c, event_id)
        .await?
        .ok_or_else(|| ApiError::not_found("Event not found"))?;
    c.commit().await?;
    Ok(Json(event))
}

/// `DELETE /api/person/{person_id}/events/{event_id}`: 204 whether or not
/// the event existed.
pub async fn delete_person_event(
    State(state): State<Arc<AppState>>,
    UrlPath((person_id, event_id)): UrlPath<(String, String)>,
) -> ApiResult<Response> {
    let mut checks = Checks::new();
    let person_id = checks.path_int("person_id", &person_id);
    let event_id = checks.path_int("event_id", &event_id);
    checks.finish()?;
    let person_id = person_id.unwrap_or_default();
    let mut tx = state.pool().begin_with("BEGIN IMMEDIATE").await?;
    if !person_exists(&mut tx, person_id).await? {
        return Err(person_not_found());
    }
    sqlx::query("DELETE FROM timelineevent WHERE id = ? AND person_id = ?")
        .bind(event_id.unwrap_or_default())
        .bind(person_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(no_content())
}
