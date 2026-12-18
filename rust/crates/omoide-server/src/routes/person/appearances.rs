//! `app/api/person/appearances.py`: where a person appears (faces, media,
//! suggestions) and exporting their media.

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path as UrlPath, RawQuery, State};
use axum::http::HeaderMap;
use omoide_config::pypath::{expand_user, resolve_path_safe};
use omoide_db::repo::persons::{
    get_person_embedding, rebuild_person_embedding, recalculate_appearance_counts,
    set_face_embedding_person,
};
use omoide_db::vectors::distance_to_similarity;
use omoide_tasks::export::{ExportMode, run_person_media_export};
use serde_json::{Value, json};
use sqlx::{QueryBuilder, Sqlite};

use super::{person_exists, person_not_found};
use crate::body::Body;
use crate::error::{ApiError, ApiResult};
use crate::launch::{TaskLaunch, create_and_run_task};
use crate::models::{
    CursorPage, FACE_COLUMNS, FaceRead, FaceRow, MEDIA_COLUMNS, MediaRow, PersonMedia,
    ProcessingTask, rows_by_ids,
};
use crate::pagination::{KeyKind, Page, SortKey, paginate};
use crate::params::{Checks, QueryMap};
use crate::routes::media::desktop::{Client, is_local_request};
use crate::routes::media::listing::{MEDIA_SORTS, MediaFilters, media_sort_keys};
use crate::state::AppState;

/// `GET /api/person/{person_id}/suggest-faces?limit=`: unassigned faces
/// nearest to the person's centroid (distance below 1.3), nearest first.
pub async fn suggest_faces(
    State(state): State<Arc<AppState>>,
    UrlPath(person_id): UrlPath<String>,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<Vec<FaceRead>>> {
    let q = QueryMap::parse(query.as_deref());
    let mut checks = Checks::new();
    let person_id = checks.path_int("person_id", &person_id);
    let limit = checks.query_int_in(&q, "limit", 100, Some(10), Some(300));
    checks.finish()?;
    let (person_id, limit) = (person_id.unwrap_or_default(), limit.unwrap_or(100));
    let mut c = state.pool().acquire().await?;
    if !person_exists(&mut c, person_id).await? {
        return Err(person_not_found());
    }
    let Some(target) = get_person_embedding(&mut c, person_id).await? else {
        return Ok(Json(Vec::new()));
    };
    let rows: Vec<(i64, Option<f64>)> = sqlx::query_as(
        "SELECT face_id, distance FROM face_embeddings WHERE embedding MATCH ? and k = ? \
         and person_id = -1 and distance < 1.3 ORDER BY distance",
    )
    .bind(target)
    .bind(limit)
    .fetch_all(&mut *c)
    .await?;
    let ids: Vec<i64> = rows.iter().map(|r| r.0).collect();
    let distances: HashMap<i64, f64> = rows.iter().filter_map(|&(id, d)| Some((id, d?))).collect();
    let faces: Vec<FaceRow> = rows_by_ids(
        &mut c,
        &format!("SELECT {FACE_COLUMNS} FROM face"),
        "face.id",
        &ids,
    )
    .await?;
    let by_id: HashMap<i64, FaceRow> = faces.into_iter().map(|f| (f.id, f)).collect();
    let out = ids
        .iter()
        .filter_map(|id| by_id.get(id))
        .filter_map(|f| {
            // Fix F158: Python's `if dist := distance_map.get(f.id)` also
            // drops an exact match (distance 0.0)
            let dist = distances.get(&f.id).copied()?;
            Some(FaceRead {
                similarity: Some(distance_to_similarity(dist)),
                timestamp: None,
                ..f.read()
            })
        })
        .collect();
    Ok(Json(out))
}

/// `POST /api/person/{person_id}/media/{media_id}/detach`: the person's
/// faces on the media are unassigned and a manual link removed (the person
/// is removed when nothing is left).
pub async fn detach_media_from_person(
    State(state): State<Arc<AppState>>,
    UrlPath((person_id, media_id)): UrlPath<(String, String)>,
) -> ApiResult<Json<Value>> {
    let mut checks = Checks::new();
    let person_id = checks.path_int("person_id", &person_id);
    let media_id = checks.path_int("media_id", &media_id);
    checks.finish()?;
    let (person_id, media_id) = (person_id.unwrap_or_default(), media_id.unwrap_or_default());
    let mut tx = state.pool().begin_with("BEGIN IMMEDIATE").await?;
    require_appearance_parents(&mut tx, person_id, media_id).await?;
    let faces: Vec<i64> = sqlx::query_scalar(
        "SELECT face.id FROM face WHERE face.person_id = ? AND face.media_id = ?",
    )
    .bind(person_id)
    .bind(media_id)
    .fetch_all(&mut *tx)
    .await?;
    for face_id in &faces {
        sqlx::query("UPDATE face SET person_id=? WHERE face.id = ?")
            .bind(None::<i64>)
            .bind(face_id)
            .execute(&mut *tx)
            .await?;
    }
    set_face_embedding_person(&mut tx, &faces, None).await?;
    sqlx::query("DELETE FROM personmedialink WHERE person_id = ? AND media_id = ?")
        .bind(person_id)
        .bind(media_id)
        .execute(&mut *tx)
        .await?;
    recalculate_appearance_counts(&mut tx, &[person_id]).await?;
    rebuild_person_embedding(&mut tx, person_id).await?;
    tx.commit().await?;
    // the person is gone when this was their last appearance
    state.person_names.invalidate();
    Ok(Json(json!({"message": "Media detached from person"})))
}

/// `GET /api/person/{person_id}/faces?cursor=&sort_by=&media_id=&limit=`:
/// the person's faces, newest face first (or by capture time with
/// `date_desc`/`date_asc`); all of them on one media with `media_id`.
pub async fn get_faces(
    State(state): State<Arc<AppState>>,
    UrlPath(person_id): UrlPath<String>,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<CursorPage<FaceRead>>> {
    let q = QueryMap::parse(query.as_deref());
    let mut checks = Checks::new();
    let person_id = checks.path_int("person_id", &person_id);
    let cursor = q.get("cursor").map(str::to_owned);
    let sort_by = q.get("sort_by").unwrap_or("id_desc").to_owned();
    let media_id = checks.query_int(&q, "media_id");
    let limit = checks.query_int(&q, "limit");
    checks.finish()?;
    let (person_id, limit) = (person_id.unwrap_or_default(), limit.unwrap_or(10));
    let mut c = state.pool().acquire().await?;
    if !person_exists(&mut c, person_id).await? {
        return Err(person_not_found());
    }
    if let Some(media_id) = media_id {
        let faces: Vec<FaceRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {FACE_COLUMNS} FROM face WHERE face.person_id = ? AND face.media_id = ?"
        )))
        .bind(person_id)
        .bind(media_id)
        .fetch_all(&mut *c)
        .await?;
        return Ok(Json(CursorPage {
            items: faces.iter().map(FaceRow::read).collect(),
            next_cursor: None,
        }));
    }
    const DATE_ASC: [SortKey; 2] = [
        SortKey::new("media.created_at", true, KeyKind::DateTime),
        SortKey::new("face.id", true, KeyKind::Int),
    ];
    const DATE_DESC: [SortKey; 2] = [
        SortKey::new("media.created_at", false, KeyKind::DateTime),
        SortKey::new("face.id", false, KeyKind::Int),
    ];
    const ID_DESC: [SortKey; 1] = [SortKey::new("face.id", false, KeyKind::Int)];
    let (from_where, keys): (&str, &[SortKey]) = match sort_by.as_str() {
        "date_asc" => (
            "FROM face JOIN media ON face.media_id = media.id WHERE face.person_id = ",
            &DATE_ASC,
        ),
        "date_desc" => (
            "FROM face JOIN media ON face.media_id = media.id WHERE face.person_id = ",
            &DATE_DESC,
        ),
        _ => ("FROM face WHERE face.person_id = ", &ID_DESC),
    };
    let (faces, next_cursor) = paginate::<FaceRow>(
        &mut c,
        FACE_COLUMNS,
        from_where,
        |q: &mut QueryBuilder<Sqlite>| {
            q.push_bind(person_id);
        },
        Page {
            keys,
            cursor: cursor.as_deref(),
            limit,
            tag: &sort_by,
        },
    )
    .await?;
    Ok(Json(CursorPage {
        items: faces.iter().map(FaceRow::read).collect(),
        next_cursor,
    }))
}

fn push_id_list(q: &mut QueryBuilder<Sqlite>, ids: &[i64]) {
    q.push("(");
    let mut list = q.separated(", ");
    for id in ids {
        list.push_bind(*id);
    }
    q.push(")");
}

/// `GET /api/person/{person_id}/media-appearances?with_person_ids=&tags=&limit=&cursor=`:
/// media showing the person (and everyone in `with_person_ids`), by face
/// or manual link, newest capture first by default. Supports library filters and sort orders.
pub async fn get_appearances(
    State(state): State<Arc<AppState>>,
    UrlPath(person_id): UrlPath<String>,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<CursorPage<PersonMedia>>> {
    let q = QueryMap::parse(query.as_deref());
    let mut checks = Checks::new();
    let person_id = checks.path_int("person_id", &person_id);
    let with_person_ids = checks.query_int_list(&q, "with_person_ids", false);
    let tags = crate::routes::media::listing::tag_filters(&q);
    let sort = checks.query_literal(&q, "sort", &MEDIA_SORTS, "newest");
    let limit = checks.query_int(&q, "limit");
    let cursor = q.get("cursor").map(str::to_owned);
    checks.finish()?;
    let filters = MediaFilters::parse(&q)?;
    let sort = sort.unwrap_or_default();
    let (person_id, limit) = (person_id.unwrap_or_default(), limit.unwrap_or(30));
    let mut c = state.pool().acquire().await?;
    if !person_exists(&mut c, person_id).await? {
        return Err(person_not_found());
    }
    // list(set([person_id] + with_person_ids))
    let required: Vec<i64> = std::iter::once(person_id)
        .chain(with_person_ids.unwrap_or_default())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let tag = if sort == "newest"
        && filters == MediaFilters::default()
        && tags.is_empty()
        && required.len() == 1
    {
        String::new()
    } else {
        serde_json::to_string(&(&required, &tags, &sort, &filters))
            .expect("serializable appearance filters")
    };
    let (rows, next_cursor) = paginate::<MediaRow>(
        &mut c,
        MEDIA_COLUMNS,
        "FROM media WHERE media.id IN (SELECT anon_1.media_id FROM (SELECT face.person_id AS \
         person_id, face.media_id AS media_id FROM face WHERE face.person_id IN ",
        |q: &mut QueryBuilder<Sqlite>| {
            push_id_list(q, &required);
            q.push(
                " UNION ALL SELECT personmedialink.person_id AS person_id, \
                 personmedialink.media_id AS media_id FROM personmedialink \
                 WHERE personmedialink.person_id IN ",
            );
            push_id_list(q, &required);
            q.push(
                ") AS anon_1 GROUP BY anon_1.media_id \
                 HAVING count(distinct(anon_1.person_id)) = ",
            )
            .push_bind(required.len() as i64)
            .push(")");
            crate::routes::media::listing::bind_tag_filters(q, &tags);
            filters.bind(q);
        },
        Page {
            keys: &media_sort_keys(&sort),
            cursor: cursor.as_deref(),
            limit,
            tag: &tag,
        },
    )
    .await?;
    Ok(Json(CursorPage {
        items: rows.into_iter().map(PersonMedia::from).collect(),
        next_cursor,
    }))
}

/// `POST /api/person/{person_id}/export-media` (`PersonMediaExportRequest`):
/// a task copying or moving every original showing the person into an
/// existing folder. Desktop app or local session only; one export at a
/// time.
pub async fn export_person_media(
    State(state): State<Arc<AppState>>,
    UrlPath(person_id): UrlPath<String>,
    client: Client,
    headers: HeaderMap,
    bytes: Bytes,
) -> ApiResult<Json<ProcessingTask>> {
    let mut checks = Checks::new();
    let person_id = checks.path_int("person_id", &person_id);
    let body = Body::parse(&headers, &bytes, &mut checks)?;
    let destination_path = body.str(&mut checks, "destination_path");
    let mode = body.literal(&mut checks, "mode", &["copy", "move"]);
    checks.finish()?;
    let (person_id, destination_path) = (
        person_id.unwrap_or_default(),
        destination_path.unwrap_or_default(),
    );
    let mode = if mode.as_deref() == Some("move") {
        ExportMode::Move
    } else {
        ExportMode::Copy
    };
    let settings = state.settings();
    let general = &settings.general;
    if general.is_docker {
        return Err(ApiError::bad_request(
            "Exporting media is only available in the desktop app.",
        ));
    }
    if !general.is_binary && !is_local_request(&client) {
        return Err(ApiError::bad_request(
            "Exporting media is only allowed in the desktop app or local session.",
        ));
    }
    let mut c = state.pool().acquire().await?;
    if !person_exists(&mut c, person_id).await? {
        return Err(person_not_found());
    }
    // Path(...).expanduser().resolve(strict=True)
    let expanded = expand_user(&PathBuf::from(&destination_path));
    if std::fs::metadata(&expanded).is_err() {
        return Err(ApiError::bad_request("Selected folder does not exist"));
    }
    let destination = resolve_path_safe(&expanded);
    if !destination.is_dir() {
        return Err(ApiError::bad_request("Selected path is not a folder"));
    }
    drop(c);
    let task = create_and_run_task(
        &state,
        &headers,
        TaskLaunch::new("export_person_media").with_arguments(json!([
            person_id,
            destination.as_os_str().as_encoded_bytes(),
            mode.as_str()
        ])),
        Box::new(move |s, ctx, task_id| {
            run_person_media_export(s, ctx, task_id, person_id, &destination, mode)
        }),
    )
    .await?;
    Ok(Json(task))
}

/// `POST /api/person/{person_id}/media` (`media_id` embedded): links a
/// media to the person by hand; a media where the person already has a
/// face only loses a redundant link.
pub async fn add_media_appearance(
    State(state): State<Arc<AppState>>,
    UrlPath(person_id): UrlPath<String>,
    headers: HeaderMap,
    bytes: Bytes,
) -> ApiResult<Json<Value>> {
    let mut checks = Checks::new();
    let person_id = checks.path_int("person_id", &person_id);
    let body = Body::parse_embedded(&headers, &bytes)?;
    let media_id = body.int(&mut checks, "media_id");
    checks.finish()?;
    let (person_id, media_id) = (person_id.unwrap_or_default(), media_id.unwrap_or_default());
    let mut tx = state.pool().begin_with("BEGIN IMMEDIATE").await?;
    require_appearance_parents(&mut tx, person_id, media_id).await?;
    let answer =
        |added: bool| json!({"person_id": person_id, "media_id": media_id, "added": added});
    let has_face: Option<i64> = sqlx::query_scalar(
        "SELECT face.id FROM face WHERE face.person_id = ? AND face.media_id = ? LIMIT 1",
    )
    .bind(person_id)
    .bind(media_id)
    .fetch_optional(&mut *tx)
    .await?;
    if has_face.is_some() {
        sqlx::query("DELETE FROM personmedialink WHERE person_id = ? AND media_id = ?")
            .bind(person_id)
            .bind(media_id)
            .execute(&mut *tx)
            .await?;
        recalculate_appearance_counts(&mut tx, &[person_id]).await?;
        tx.commit().await?;
        return Ok(Json(answer(false)));
    }
    let linked: Option<i64> = sqlx::query_scalar(
        "SELECT personmedialink.person_id FROM personmedialink \
         WHERE personmedialink.person_id = ? AND personmedialink.media_id = ? LIMIT 1",
    )
    .bind(person_id)
    .bind(media_id)
    .fetch_optional(&mut *tx)
    .await?;
    if linked.is_some() {
        return Ok(Json(answer(false)));
    }
    sqlx::query("INSERT INTO personmedialink (person_id, media_id, created_at) VALUES (?, ?, ?)")
        .bind(person_id)
        .bind(media_id)
        .bind(omoide_db::repo::utc_now())
        .execute(&mut *tx)
        .await?;
    recalculate_appearance_counts(&mut tx, &[person_id]).await?;
    tx.commit().await?;
    Ok(Json(answer(true)))
}

async fn require_appearance_parents(
    c: &mut sqlx::SqliteConnection,
    person_id: i64,
    media_id: i64,
) -> ApiResult<()> {
    if !person_exists(c, person_id).await? {
        return Err(person_not_found());
    }
    let media: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM media WHERE id = ?)")
        .bind(media_id)
        .fetch_one(c)
        .await?;
    if !media {
        return Err(ApiError::not_found("Media not found"));
    }
    Ok(())
}
