//! `app/api/person/core.py`: listing, detail, rename, favorite, profile
//! face and deletion.

use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path as UrlPath, RawQuery, State};
use axum::http::HeaderMap;
use axum::response::Response;
use omoide_db::repo::persons::{auto_select_profile_face, remove_person};
use serde::Serialize;
use sqlx::{QueryBuilder, Sqlite};

use super::{PERSON_MEDIA_IDS, person_exists, person_not_found, person_path_id};
use crate::body::Body;
use crate::error::ApiResult;
use crate::models::{
    CursorPage, PERSON_COLUMNS, Person, PersonRead, PersonRow, TagSimple, person_model,
    person_reads, person_row,
};
use crate::pagination::{KeyKind, Page, SortKey, paginate};
use crate::params::{Checks, QueryMap};
use crate::routes::no_content;
use crate::routes::search::name_terms;
use crate::state::AppState;

const PERSON_SORTS: [&str; 8] = [
    "appearances_desc",
    "appearances_asc",
    "name_asc",
    "name_desc",
    "views_desc",
    "favorites",
    "newest",
    "oldest",
];

const APPEARANCES: &str = "coalesce(person.appearance_count, 0)";
const UNNAMED: &str = "CASE WHEN (trim(coalesce(person.name, '')) = '') THEN 1 ELSE 0 END";
const NAME: &str = "lower(trim(coalesce(person.name, '')))";
const VIEWS: &str = "coalesce(person.views, 0)";
const FAVORITE: &str = "CASE WHEN (person.is_favorite IS 1) THEN 1 ELSE 0 END";
const ID: &str = "person.id";

const fn key(expr: &'static str, ascending: bool, kind: KeyKind) -> SortKey {
    SortKey::new(expr, ascending, kind)
}

/// `_person_sort_keys`: every order ends with the id, so it is total.
/// Unnamed persons go last in both name orders.
fn person_sort_keys(sort: &str) -> &'static [SortKey] {
    use KeyKind::{Int, Text};
    const APPEARANCES_ASC: [SortKey; 2] = [key(APPEARANCES, true, Int), key(ID, true, Int)];
    const NAME_ASC: [SortKey; 3] = [
        key(UNNAMED, true, Int),
        key(NAME, true, Text),
        key(ID, true, Int),
    ];
    const NAME_DESC: [SortKey; 3] = [
        key(UNNAMED, true, Int),
        key(NAME, false, Text),
        key(ID, false, Int),
    ];
    const VIEWS_DESC: [SortKey; 3] = [
        key(VIEWS, false, Int),
        key(APPEARANCES, false, Int),
        key(ID, false, Int),
    ];
    const FAVORITES: [SortKey; 3] = [
        key(FAVORITE, false, Int),
        key(APPEARANCES, false, Int),
        key(ID, false, Int),
    ];
    const NEWEST: [SortKey; 1] = [key(ID, false, Int)];
    const OLDEST: [SortKey; 1] = [key(ID, true, Int)];
    const APPEARANCES_DESC: [SortKey; 2] = [key(APPEARANCES, false, Int), key(ID, false, Int)];
    match sort {
        "appearances_asc" => &APPEARANCES_ASC,
        "name_asc" => &NAME_ASC,
        "name_desc" => &NAME_DESC,
        "views_desc" => &VIEWS_DESC,
        "favorites" => &FAVORITES,
        "newest" => &NEWEST,
        "oldest" => &OLDEST,
        _ => &APPEARANCES_DESC,
    }
}

/// `GET /api/person/?name=&sort=&cursor=&limit=`.
pub async fn list_persons(
    State(state): State<Arc<AppState>>,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<CursorPage<PersonRead>>> {
    let q = QueryMap::parse(query.as_deref());
    let mut checks = Checks::new();
    let name = q.get("name").map(str::to_owned);
    let sort = checks.query_literal(&q, "sort", &PERSON_SORTS, "appearances_desc");
    let cursor = q.get("cursor").map(str::to_owned);
    let limit = checks.query_int(&q, "limit");
    checks.finish()?;
    let (sort, limit) = (sort.unwrap_or_default(), limit.unwrap_or(50));
    let terms = name.as_deref().and_then(name_terms).unwrap_or_default();
    let mut c = state.pool().acquire().await?;
    let (rows, next_cursor) = paginate::<PersonRow>(
        &mut c,
        PERSON_COLUMNS,
        "FROM person WHERE 1",
        |q: &mut QueryBuilder<Sqlite>| {
            for term in &terms {
                q.push(" AND lower(person.name) LIKE lower(")
                    .push_bind(term.clone())
                    .push(") ESCAPE '\\'");
            }
        },
        Page {
            keys: person_sort_keys(&sort),
            cursor: cursor.as_deref(),
            limit,
            tag: &sort,
        },
    )
    .await?;
    let items = person_reads(&mut c, &rows).await?;
    Ok(Json(CursorPage { items, next_cursor }))
}

/// `ProfileFace`.
#[derive(Debug, Serialize)]
pub struct ProfileFace {
    pub id: i64,
    pub thumbnail_path: Option<String>,
}

/// `PersonDetail`.
#[derive(Debug, Serialize)]
pub struct PersonDetail {
    pub id: i64,
    pub name: Option<String>,
    pub profile_face_id: Option<i64>,
    pub profile_face: Option<ProfileFace>,
    pub tags: Vec<TagSimple>,
    pub appearance_count: i64,
    pub is_favorite: bool,
}

/// `GET /api/person/{person_id}`: the appearance count is counted live. A
/// profile face that no longer exists is cleared, except in presentation
/// mode.
pub async fn get_person(
    State(state): State<Arc<AppState>>,
    UrlPath(person_id): UrlPath<String>,
) -> ApiResult<Json<PersonDetail>> {
    let person_id = person_path_id(&person_id)?;
    let mut c = state.pool().acquire().await?;
    let person = person_row(&mut c, person_id)
        .await?
        .ok_or_else(person_not_found)?;
    let profile_face: Option<ProfileFace> = match person.profile_face_id {
        Some(face_id) => {
            let face: Option<(i64, Option<String>)> =
                sqlx::query_as("SELECT face.id, face.thumbnail_path FROM face WHERE face.id = ?")
                    .bind(face_id)
                    .fetch_optional(&mut *c)
                    .await?;
            if face.is_none() && !state.settings().general.presentation_mode {
                sqlx::query("UPDATE person SET profile_face_id=? WHERE person.id = ?")
                    .bind(None::<i64>)
                    .bind(person_id)
                    .execute(&mut *c)
                    .await?;
            }
            face.map(|(id, thumbnail_path)| ProfileFace { id, thumbnail_path })
        }
        None => None,
    };
    let media_count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT count(DISTINCT anon_1.media_id) AS count_1 FROM ({PERSON_MEDIA_IDS}) AS anon_1"
    )))
    .bind(person_id)
    .fetch_one(&mut *c)
    .await?;
    let tags: Vec<TagSimple> = sqlx::query_as(
        "SELECT tag.id, tag.name FROM tag, persontaglink \
         WHERE ? = persontaglink.person_id AND tag.id = persontaglink.tag_id",
    )
    .bind(person_id)
    .fetch_all(&mut *c)
    .await?;
    Ok(Json(PersonDetail {
        id: person.id,
        name: person.name,
        profile_face_id: profile_face.as_ref().map(|f| f.id),
        profile_face,
        tags,
        appearance_count: media_count,
        is_favorite: person.is_favorite,
    }))
}

fn path_id_and_body(
    raw_id: &str,
    headers: &HeaderMap,
    bytes: &[u8],
) -> ApiResult<(Checks, i64, Body)> {
    let mut checks = Checks::new();
    let id = checks.path_int("person_id", raw_id);
    let body = Body::parse(headers, bytes, &mut checks)?;
    Ok((checks, id.unwrap_or_default(), body))
}

/// `PATCH /api/person/{person_id}` (`PersonUpdate`): only the fields the
/// body sets change.
pub async fn update_person(
    State(state): State<Arc<AppState>>,
    UrlPath(person_id): UrlPath<String>,
    headers: HeaderMap,
    bytes: Bytes,
) -> ApiResult<Json<Person>> {
    let (mut checks, person_id, body) = path_id_and_body(&person_id, &headers, &bytes)?;
    let name = body.opt_str(&mut checks, "name");
    let profile_face_id = body.opt_int(&mut checks, "profile_face_id");
    checks.finish()?;
    let mut c = state.pool().acquire().await?;
    if !person_exists(&mut c, person_id).await? {
        return Err(person_not_found());
    }
    let set_name = body.has("name");
    let set_face = body.has("profile_face_id");
    if set_name || set_face {
        let mut q = QueryBuilder::<Sqlite>::new("UPDATE person SET ");
        let mut sets = q.separated(", ");
        if set_name {
            sets.push("name=").push_bind_unseparated(name.flatten());
        }
        if set_face {
            sets.push("profile_face_id=")
                .push_bind_unseparated(profile_face_id.flatten());
        }
        q.push(" WHERE person.id = ").push_bind(person_id);
        q.build().execute(&mut *c).await?;
    }
    if set_name {
        state.person_names.invalidate();
    }
    let person = person_model(&mut c, person_id)
        .await?
        .ok_or_else(person_not_found)?;
    Ok(Json(person))
}

/// `PATCH /api/person/{person_id}/favorite` (`FavoriteUpdate`).
pub async fn update_person_favorite(
    State(state): State<Arc<AppState>>,
    UrlPath(person_id): UrlPath<String>,
    headers: HeaderMap,
    bytes: Bytes,
) -> ApiResult<Json<PersonRead>> {
    let (mut checks, person_id, body) = path_id_and_body(&person_id, &headers, &bytes)?;
    let is_favorite = body.bool(&mut checks, "is_favorite");
    checks.finish()?;
    let mut c = state.pool().acquire().await?;
    if !person_exists(&mut c, person_id).await? {
        return Err(person_not_found());
    }
    sqlx::query("UPDATE person SET is_favorite=? WHERE person.id = ?")
        .bind(is_favorite.unwrap_or(false))
        .bind(person_id)
        .execute(&mut *c)
        .await?;
    let row = person_row(&mut c, person_id)
        .await?
        .ok_or_else(person_not_found)?;
    let mut reads = person_reads(&mut c, &[row]).await?;
    Ok(Json(reads.remove(0)))
}

/// `POST /api/person/{person_id}/profile_face/auto`.
pub async fn auto_profile_face(
    State(state): State<Arc<AppState>>,
    UrlPath(person_id): UrlPath<String>,
) -> ApiResult<Json<Person>> {
    let person_id = person_path_id(&person_id)?;
    let mut tx = state.pool().begin().await?;
    if !person_exists(&mut tx, person_id).await? {
        return Err(person_not_found());
    }
    auto_select_profile_face(&mut tx, person_id).await?;
    tx.commit().await?;
    let mut c = state.pool().acquire().await?;
    let person = person_model(&mut c, person_id)
        .await?
        .ok_or_else(person_not_found)?;
    Ok(Json(person))
}

/// `PersonBulkDeleteResponse`.
#[derive(Debug, Serialize)]
pub struct PersonBulkDeleteResponse {
    pub deleted_ids: Vec<i64>,
    pub skipped_ids: Vec<i64>,
}

/// `POST /api/person/bulk-delete` (`PersonBulkDeleteRequest`): each person
/// in its own transaction; unknown ones are skipped.
pub async fn delete_persons_bulk(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    bytes: Bytes,
) -> ApiResult<Json<PersonBulkDeleteResponse>> {
    let mut checks = Checks::new();
    let body = Body::parse(&headers, &bytes, &mut checks)?;
    let person_ids = body.int_list(&mut checks, "person_ids");
    checks.finish()?;
    let mut deleted_ids = Vec::new();
    let mut skipped_ids = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for person_id in person_ids.unwrap_or_default() {
        if !seen.insert(person_id) {
            continue;
        }
        let mut tx = state.pool().begin().await?;
        match remove_person(&mut tx, person_id).await {
            Ok(true) => {
                tx.commit().await?;
                deleted_ids.push(person_id);
            }
            Ok(false) => {
                skipped_ids.push(person_id);
                tracing::warn!(
                    "Skipping deletion of person {person_id} due to API error: Person not found"
                );
            }
            Err(e) => {
                skipped_ids.push(person_id);
                tracing::error!("Unexpected error while deleting person {person_id}: {e}");
            }
        }
    }
    if !deleted_ids.is_empty() {
        state.person_names.invalidate();
    }
    Ok(Json(PersonBulkDeleteResponse {
        deleted_ids,
        skipped_ids,
    }))
}

/// `DELETE /api/person/{person_id}`: the person and everything referencing
/// them; their faces stay, unassigned.
pub async fn delete_person(
    State(state): State<Arc<AppState>>,
    UrlPath(person_id): UrlPath<String>,
) -> ApiResult<Response> {
    let person_id = person_path_id(&person_id)?;
    crate::presentation::ensure_writable(&state)?;
    let mut tx = state.pool().begin().await?;
    if !remove_person(&mut tx, person_id).await? {
        return Err(person_not_found());
    }
    tx.commit().await?;
    state.person_names.invalidate();
    Ok(no_content())
}
