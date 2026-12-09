//! `app/api/person/merging.py`: similar persons and merging them.

use std::collections::HashSet;
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path as UrlPath, State};
use axum::http::HeaderMap;
use omoide_db::repo::persons::{get_person_embedding, merge_person_into};
use serde::Serialize;
use sqlx::SqliteConnection;

use super::{person_exists, person_not_found, person_path_id};
use crate::body::Body;
use crate::error::{ApiError, ApiResult};
use crate::models::{Person, person_model};
use crate::params::Checks;
use crate::state::AppState;

/// Why `merge_person_into` refused (Python raises these before changing
/// anything).
enum MergeRefused {
    Same,
    Missing,
}

impl From<MergeRefused> for ApiError {
    fn from(r: MergeRefused) -> ApiError {
        match r {
            MergeRefused::Same => ApiError::bad_request("source_id and target_id must differ"),
            MergeRefused::Missing => ApiError::not_found("Source or target person not found"),
        }
    }
}

/// `merge_person_into(session, source, target)` with its own commit.
async fn merge(
    state: &AppState,
    source_id: i64,
    target_id: i64,
) -> ApiResult<Result<(), MergeRefused>> {
    if source_id == target_id {
        return Ok(Err(MergeRefused::Same));
    }
    let mut tx = state.pool().begin().await?;
    if !person_exists(&mut tx, source_id).await? || !person_exists(&mut tx, target_id).await? {
        return Ok(Err(MergeRefused::Missing));
    }
    merge_person_into(&mut tx, source_id, target_id).await?;
    tx.commit().await?;
    state.person_names.invalidate();
    Ok(Ok(()))
}

/// `POST /api/person/merge` (`MergePersonsRequest`): the source folds into
/// the target, which is returned.
pub async fn merge_persons(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    bytes: Bytes,
) -> ApiResult<Json<Person>> {
    let mut checks = Checks::new();
    let body = Body::parse(&headers, &bytes, &mut checks)?;
    let source_id = body.int(&mut checks, "source_id");
    let target_id = body.int(&mut checks, "target_id");
    checks.finish()?;
    let (source_id, target_id) = (source_id.unwrap_or_default(), target_id.unwrap_or_default());
    merge(&state, source_id, target_id).await??;
    let mut c = state.pool().acquire().await?;
    let person = person_model(&mut c, target_id)
        .await?
        .ok_or_else(person_not_found)?;
    Ok(Json(person))
}

/// `MergePersonsResult`.
#[derive(Debug, Serialize)]
pub struct MergePersonsResult {
    pub merged_ids: Vec<i64>,
    pub skipped_ids: Vec<i64>,
}

/// Merges each source into the target; refused ones are skipped.
async fn merge_all(
    state: &AppState,
    target_id: i64,
    sources: impl IntoIterator<Item = i64>,
    skip_self: bool,
) -> ApiResult<MergePersonsResult> {
    let mut merged_ids = Vec::new();
    let mut skipped_ids = Vec::new();
    let mut seen = HashSet::new();
    for source_id in sources {
        if !seen.insert(source_id) {
            continue;
        }
        if source_id == target_id {
            if skip_self {
                skipped_ids.push(source_id);
            }
            continue;
        }
        match merge(state, source_id, target_id).await? {
            Ok(()) => merged_ids.push(source_id),
            Err(_) => skipped_ids.push(source_id),
        }
    }
    Ok(MergePersonsResult {
        merged_ids,
        skipped_ids,
    })
}

/// `POST /api/person/{person_id}/merge-multiple` (`MergePersonsBulkRequest`).
pub async fn merge_multiple_persons(
    State(state): State<Arc<AppState>>,
    UrlPath(person_id): UrlPath<String>,
    headers: HeaderMap,
    bytes: Bytes,
) -> ApiResult<Json<MergePersonsResult>> {
    let mut checks = Checks::new();
    let person_id = checks.path_int("person_id", &person_id);
    let body = Body::parse(&headers, &bytes, &mut checks)?;
    let source_ids = body.int_list(&mut checks, "source_ids");
    checks.finish()?;
    let result = merge_all(
        &state,
        person_id.unwrap_or_default(),
        source_ids.unwrap_or_default(),
        true,
    )
    .await?;
    Ok(Json(result))
}

/// `SimilarPerson`.
#[derive(Debug, Clone, Serialize)]
pub struct SimilarPerson {
    pub id: i64,
    pub name: Option<String>,
    pub similarity: f64,
    pub thumbnail: Option<String>,
}

/// The 20 persons whose centroids are nearest to the person's, with the
/// similarity in percent (two decimals).
async fn similarities(c: &mut SqliteConnection, person_id: i64) -> ApiResult<Vec<SimilarPerson>> {
    if !person_exists(c, person_id).await? {
        return Err(person_not_found());
    }
    let Some(vec) = get_person_embedding(c, person_id).await? else {
        return Ok(Vec::new());
    };
    const K: i64 = 20;
    /// `(person_id, person_name, thumbnail_path, similarity_pct)`.
    type Row = (i64, Option<String>, Option<String>, Option<f64>);
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT p.id AS person_id, p.name AS person_name, \
             profile_f.thumbnail_path AS thumbnail_path, \
             ROUND((1.0 - (MIN(pe.distance) * MIN(pe.distance)) / 2.0) * 100, 2) AS similarity_pct \
         FROM person_embeddings AS pe \
         JOIN person AS p ON p.id = pe.person_id \
         LEFT JOIN face AS profile_f ON p.profile_face_id = profile_f.id \
         WHERE pe.person_id != ? AND pe.embedding MATCH ? AND pe.k = ? \
         GROUP BY p.id, p.name, profile_f.thumbnail_path \
         ORDER BY MIN(pe.distance) ASC LIMIT ?",
    )
    .bind(person_id)
    .bind(vec)
    .bind(K)
    .bind(K)
    .fetch_all(&mut *c)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, name, thumbnail, similarity)| SimilarPerson {
            id,
            name,
            similarity: similarity.unwrap_or(f64::NAN),
            thumbnail,
        })
        .collect())
}

/// `GET /api/person/{person_id}/similarities`.
pub async fn get_similarities(
    State(state): State<Arc<AppState>>,
    UrlPath(person_id): UrlPath<String>,
) -> ApiResult<Json<Vec<SimilarPerson>>> {
    let person_id = person_path_id(&person_id)?;
    let mut c = state.pool().acquire().await?;
    Ok(Json(similarities(&mut c, person_id).await?))
}

/// `POST /api/person/{person_id}/merge-similar`: merges every similar
/// person at or above `person_merge_percent_similarity`.
pub async fn auto_merge_similar_persons(
    State(state): State<Arc<AppState>>,
    UrlPath(person_id): UrlPath<String>,
) -> ApiResult<Json<MergePersonsResult>> {
    let person_id = person_path_id(&person_id)?;
    let threshold = state
        .settings()
        .face_recognition
        .person_merge_percent_similarity as f64;
    let similar = {
        let mut c = state.pool().acquire().await?;
        similarities(&mut c, person_id).await?
    };
    let candidates = similar
        .iter()
        .filter(|s| s.similarity >= threshold)
        .map(|s| s.id)
        .collect::<Vec<_>>();
    Ok(Json(merge_all(&state, person_id, candidates, false).await?))
}
