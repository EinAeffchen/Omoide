//! `app/api/face.py`: assigning, detaching and deleting faces, orphans, and
//! new persons from faces.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use omoide_db::repo::persons::{
    delete_face_embeddings, rebuild_person_embedding, recalculate_appearance_counts,
    set_face_embedding_person,
};
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::{QueryBuilder, Sqlite, SqliteConnection};

use crate::body::Body;
use crate::error::{ApiError, ApiResult};
use crate::models::{CursorPage, FACE_COLUMNS, FaceRead, FaceRow, rows_by_ids};
use crate::pagination::{KeyKind, Page, SortKey, paginate};
use crate::params::{Checks, QueryMap};
use crate::routes::person::{person_exists, person_not_found};
use crate::state::AppState;

/// `_load_faces`: the faces in request order (first occurrence), unknown
/// ids logged and skipped.
async fn load_faces(c: &mut SqliteConnection, face_ids: &[i64]) -> sqlx::Result<Vec<FaceRow>> {
    if face_ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows: Vec<FaceRow> = rows_by_ids(
        c,
        &format!("SELECT {FACE_COLUMNS} FROM face"),
        "face.id",
        face_ids,
    )
    .await?;
    let mut by_id: HashMap<i64, FaceRow> = rows.into_iter().map(|f| (f.id, f)).collect();
    let missing: Vec<i64> = face_ids
        .iter()
        .copied()
        .filter(|id| !by_id.contains_key(id))
        .collect();
    if !missing.is_empty() {
        tracing::warn!("Skipping unknown face ids: {missing:?}");
    }
    let mut seen = HashSet::new();
    Ok(face_ids
        .iter()
        .filter(|id| seen.insert(**id))
        .filter_map(|id| by_id.remove(id))
        .collect())
}

/// `_refresh_persons`: counts and centroids of the persons whose faces
/// changed; a person left without faces or links is removed.
async fn refresh_persons(c: &mut SqliteConnection, person_ids: &BTreeSet<i64>) -> sqlx::Result<()> {
    let ids: Vec<i64> = person_ids.iter().copied().collect();
    recalculate_appearance_counts(c, &ids).await?;
    for pid in ids {
        rebuild_person_embedding(c, pid).await?;
    }
    Ok(())
}

/// Assigns the faces to the person (face rows and the vec table).
async fn set_faces_person(
    c: &mut SqliteConnection,
    face_ids: &[i64],
    person_id: Option<i64>,
) -> sqlx::Result<()> {
    set_face_embedding_person(c, face_ids, person_id).await?;
    for face_id in face_ids {
        sqlx::query("UPDATE face SET person_id=? WHERE face.id = ?")
            .bind(person_id)
            .bind(face_id)
            .execute(&mut *c)
            .await?;
    }
    Ok(())
}

/// `POST /api/faces/assign` (`FaceAssign`).
pub async fn assign_faces(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    bytes: Bytes,
) -> ApiResult<Json<Value>> {
    let mut checks = Checks::new();
    let body = Body::parse(&headers, &bytes, &mut checks)?;
    let person_id = body.int(&mut checks, "person_id");
    let face_ids = body.int_list(&mut checks, "face_ids");
    checks.finish()?;
    let (person_id, face_ids) = (person_id.unwrap_or_default(), face_ids.unwrap_or_default());
    let mut tx = state.pool().begin().await?;
    if !person_exists(&mut tx, person_id).await? {
        return Err(person_not_found());
    }
    let mut affected = BTreeSet::from([person_id]);
    let mut moved = Vec::new();
    for face in load_faces(&mut tx, &face_ids).await? {
        if face.person_id == Some(person_id) {
            continue;
        }
        if let Some(old) = face.person_id {
            affected.insert(old);
        }
        moved.push(face.id);
    }
    set_faces_person(&mut tx, &moved, Some(person_id)).await?;
    refresh_persons(&mut tx, &affected).await?;
    tx.commit().await?;
    state.person_names.invalidate();
    Ok(Json(json!({"message": "Faces assigned successfully"})))
}

/// `POST /api/faces/detach` (`face_ids` embedded).
pub async fn detach_faces(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    bytes: Bytes,
) -> ApiResult<Json<Value>> {
    let mut checks = Checks::new();
    let body = Body::parse_embedded(&headers, &bytes)?;
    let face_ids = body.int_list(&mut checks, "face_ids");
    checks.finish()?;
    let mut tx = state.pool().begin().await?;
    let mut affected = BTreeSet::new();
    let mut detached = Vec::new();
    for face in load_faces(&mut tx, &face_ids.unwrap_or_default()).await? {
        let Some(old) = face.person_id else {
            continue;
        };
        affected.insert(old);
        detached.push(face.id);
    }
    set_faces_person(&mut tx, &detached, None).await?;
    refresh_persons(&mut tx, &affected).await?;
    tx.commit().await?;
    state.person_names.invalidate();
    Ok(Json(json!({"message": "Faces detached successfully"})))
}

/// `DELETE /api/faces/?face_ids=…`: the faces, their embeddings and, once
/// committed, their thumbnails.
pub async fn delete_faces(
    State(state): State<Arc<AppState>>,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<Value>> {
    let q = QueryMap::parse(query.as_deref());
    let mut checks = Checks::new();
    let face_ids = checks.query_int_list(&q, "face_ids", true);
    checks.finish()?;
    let mut tx = state.pool().begin().await?;
    let faces = load_faces(&mut tx, &face_ids.unwrap_or_default()).await?;
    let affected: BTreeSet<i64> = faces.iter().filter_map(|f| f.person_id).collect();
    let thumbnails: Vec<String> = faces
        .iter()
        .filter_map(|f| f.thumbnail_path.clone())
        .filter(|t| !t.is_empty())
        .collect();
    let ids: Vec<i64> = faces.iter().map(|f| f.id).collect();
    // profile faces are released first; the refresh picks new ones
    if !ids.is_empty() {
        let mut q = QueryBuilder::<Sqlite>::new(
            "UPDATE person SET profile_face_id=NULL WHERE person.profile_face_id IN (",
        );
        let mut list = q.separated(", ");
        for id in &ids {
            list.push_bind(*id);
        }
        q.push(")");
        q.build().execute(&mut *tx).await?;
    }
    delete_face_embeddings(&mut tx, &ids).await?;
    for id in &ids {
        sqlx::query("DELETE FROM face WHERE face.id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    refresh_persons(&mut tx, &affected).await?;
    tx.commit().await?;
    state.person_names.invalidate();
    let thumb_dir = state.settings().general.thumb_dir();
    let mut cleanup_failures = 0;
    for thumbnail in thumbnails {
        let path = thumb_dir.join(&thumbnail);
        if let Err(e) = std::fs::remove_file(&path)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(path = %path.display(), %e, "Could not delete face thumbnail");
            cleanup_failures += 1;
        }
    }
    if cleanup_failures > 0 {
        return Ok(Json(json!({
            "message": "Faces deleted. Some thumbnails could not be removed.",
            "thumbnail_cleanup_failures": cleanup_failures,
        })));
    }
    Ok(Json(json!({"message": "Faces deleted successfully"})))
}

/// `GET /api/faces/orphans?cursor=&sort_by=&limit=`: faces without a
/// person, newest face first (or by capture time with `date_desc`/`date_asc`,
/// like a person's faces).
pub async fn get_orphans(
    State(state): State<Arc<AppState>>,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<CursorPage<FaceRead>>> {
    let q = QueryMap::parse(query.as_deref());
    let mut checks = Checks::new();
    let cursor = q.get("cursor").map(str::to_owned);
    let sort_by = q.get("sort_by").unwrap_or("id_desc");
    let limit = checks.query_int(&q, "limit");
    checks.finish()?;
    const DATE_ASC: [SortKey; 2] = [
        SortKey::new("media.created_at", true, KeyKind::DateTime),
        SortKey::new("face.id", true, KeyKind::Int),
    ];
    const DATE_DESC: [SortKey; 2] = [
        SortKey::new("media.created_at", false, KeyKind::DateTime),
        SortKey::new("face.id", false, KeyKind::Int),
    ];
    const ID_DESC: [SortKey; 1] = [SortKey::new("face.id", false, KeyKind::Int)];
    const BY_DATE: &str =
        "FROM face JOIN media ON face.media_id = media.id WHERE face.person_id IS NULL";
    // The default order keeps the empty cursor tag the Python API used, so
    // earlier cursors and the contract recordings stay valid.
    let (from_where, keys, tag): (&str, &[SortKey], &str) = match sort_by {
        "date_asc" => (BY_DATE, &DATE_ASC, "date_asc"),
        "date_desc" => (BY_DATE, &DATE_DESC, "date_desc"),
        _ => ("FROM face WHERE face.person_id IS NULL", &ID_DESC, ""),
    };
    let mut c = state.pool().acquire().await?;
    let (faces, next_cursor) = paginate::<FaceRow>(
        &mut c,
        FACE_COLUMNS,
        from_where,
        |_: &mut QueryBuilder<Sqlite>| {},
        Page {
            keys,
            cursor: cursor.as_deref(),
            limit: limit.unwrap_or(48),
            tag,
        },
    )
    .await?;
    Ok(Json(CursorPage {
        items: faces.iter().map(FaceRow::read).collect(),
        next_cursor,
    }))
}

/// `PersonMinimal`.
#[derive(Debug, Serialize)]
pub struct PersonMinimal {
    pub id: i64,
    pub name: Option<String>,
}

/// `POST /api/faces/create_person` (`face_ids`, `name` embedded): a new
/// person from the faces, the first one as profile face.
pub async fn create_person_from_faces(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    bytes: Bytes,
) -> ApiResult<Response> {
    let mut checks = Checks::new();
    let body = Body::parse_embedded(&headers, &bytes)?;
    let face_ids = body.int_list(&mut checks, "face_ids");
    let name = body.opt_str(&mut checks, "name");
    checks.finish()?;
    let face_ids = face_ids.unwrap_or_default();
    if face_ids.is_empty() {
        return Err(ApiError::bad_request("No face IDs provided"));
    }
    let mut tx = state.pool().begin().await?;
    let faces = load_faces(&mut tx, &face_ids).await?;
    if faces.is_empty() {
        return Err(ApiError::not_found("No valid faces found"));
    }
    let media_count = faces
        .iter()
        .map(|f| f.media_id)
        .collect::<HashSet<_>>()
        .len() as i64;
    let (person_id, name): (i64, Option<String>) = sqlx::query_as(
        "INSERT INTO person (name, age, gender, views, is_favorite, profile_face_id, \
         appearance_count) VALUES (?, NULL, NULL, 0, 0, ?, ?) RETURNING id, name",
    )
    .bind(name.flatten())
    .bind(faces[0].id)
    .bind(media_count)
    .fetch_one(&mut *tx)
    .await?;
    let mut affected = BTreeSet::from([person_id]);
    affected.extend(faces.iter().filter_map(|f| f.person_id));
    let ids: Vec<i64> = faces.iter().map(|f| f.id).collect();
    set_faces_person(&mut tx, &ids, Some(person_id)).await?;
    refresh_persons(&mut tx, &affected).await?;
    tx.commit().await?;
    state.person_names.invalidate();
    Ok((
        StatusCode::CREATED,
        Json(PersonMinimal {
            id: person_id,
            name,
        }),
    )
        .into_response())
}
