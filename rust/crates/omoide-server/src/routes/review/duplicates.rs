//! `app/api/duplicates.py`: duplicate groups, their statistics and
//! resolving a group.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use omoide_config::pypath::parent_str;
use omoide_tasks::media_processing::delete_record;
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::QueryBuilder;

use super::{blacklist_record, delete_media_file};
use crate::body::Body;
use crate::error::{ApiError, ApiResult};
use crate::models::{MediaPreview, MediaPreviewRow, PREVIEW_COLUMNS};
use crate::pagination::{KeyKind, Page, SortKey, paginate};
use crate::params::{Checks, QueryMap};
use crate::routes::with_session;
use crate::state::AppState;

/// `DuplicateGroup` (schema).
#[derive(Debug, Serialize)]
pub struct DuplicateGroupRead {
    group_id: i64,
    items: Vec<MediaPreview>,
}

/// `DuplicatePage`.
#[derive(Debug, Serialize)]
pub struct DuplicatePage {
    items: Vec<DuplicateGroupRead>,
    next_cursor: Option<String>,
}

#[derive(sqlx::FromRow)]
struct GroupMediaRow {
    group_id: i64,
    #[sqlx(flatten)]
    media: MediaPreviewRow,
}

/// `GET /api/duplicates?cursor=&limit=10&sort_by=count&media_type=&min_count=2`.
pub async fn get_duplicates(
    State(state): State<Arc<AppState>>,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<DuplicatePage>> {
    let q = QueryMap::parse(query.as_deref());
    let mut checks = Checks::new();
    let cursor = q.get("cursor").map(str::to_owned);
    let limit = checks.query_int_in(&q, "limit", 10, Some(1), Some(50));
    let sort_by = checks.query_literal(&q, "sort_by", &["count", "size"], "count");
    let media_type = match q.get("media_type") {
        Some(_) => checks
            .query_literal(&q, "media_type", &["image", "video"], "image")
            .map(Some),
        None => Some(None),
    };
    let min_count = checks.query_int_in(&q, "min_count", 2, Some(2), None);
    checks.finish()?;
    let (limit, sort_by, media_type, min_count) = (
        limit.unwrap_or(10),
        sort_by.unwrap_or_default(),
        media_type.flatten(),
        min_count.unwrap_or(2),
    );
    let by_size = sort_by == "size";
    let mut from = String::from(
        "FROM duplicategroup JOIN (SELECT duplicatemedia.group_id AS group_id, \
         count(duplicatemedia.media_id) AS item_count FROM duplicatemedia \
         GROUP BY duplicatemedia.group_id) AS anon_1 ON duplicategroup.id = anon_1.group_id",
    );
    if by_size {
        from.push_str(
            " JOIN (SELECT duplicatemedia.group_id AS group_id, coalesce(sum(media.size), 0) \
             AS total_size FROM duplicatemedia JOIN media ON media.id = duplicatemedia.media_id \
             GROUP BY duplicatemedia.group_id) AS anon_2 ON duplicategroup.id = anon_2.group_id",
        );
    }
    from.push_str(" WHERE ");
    const BY_COUNT: [SortKey; 2] = [
        SortKey::new("anon_1.item_count", false, KeyKind::Int),
        SortKey::new("duplicategroup.id", true, KeyKind::Int),
    ];
    const BY_SIZE: [SortKey; 2] = [
        SortKey::new("anon_2.total_size", false, KeyKind::Int),
        SortKey::new("duplicategroup.id", true, KeyKind::Int),
    ];
    let mut c = state.pool().acquire().await?;
    let (groups, next_cursor) = paginate::<(i64,)>(
        &mut c,
        "duplicategroup.id",
        &from,
        |q| {
            q.push("anon_1.item_count >= ").push_bind(min_count);
            if let Some(t) = media_type.as_deref() {
                q.push(
                    " AND duplicategroup.id IN (SELECT DISTINCT duplicatemedia.group_id \
                     FROM duplicatemedia JOIN media ON media.id = duplicatemedia.media_id WHERE ",
                );
                q.push(if t == "image" {
                    "media.duration IS NULL)"
                } else {
                    "media.duration IS NOT NULL)"
                });
            }
        },
        Page {
            keys: if by_size { &BY_SIZE } else { &BY_COUNT },
            cursor: cursor.as_deref(),
            limit,
            tag: &sort_by,
        },
    )
    .await?;
    let ids: Vec<i64> = groups.into_iter().map(|(id,)| id).collect();
    let mut members: HashMap<i64, Vec<MediaPreview>> = HashMap::new();
    if !ids.is_empty() {
        let mut q = QueryBuilder::new(format!(
            "SELECT duplicatemedia.group_id AS group_id, {PREVIEW_COLUMNS} FROM duplicatemedia \
             JOIN media ON media.id = duplicatemedia.media_id WHERE duplicatemedia.group_id IN ("
        ));
        let mut list = q.separated(", ");
        for id in &ids {
            list.push_bind(*id);
        }
        // `sorted(group.media_links, key=media_id)`
        q.push(") ORDER BY duplicatemedia.media_id");
        let rows: Vec<GroupMediaRow> = q.build_query_as().fetch_all(&mut *c).await?;
        for r in rows {
            members
                .entry(r.group_id)
                .or_default()
                .push(MediaPreview::from(r.media));
        }
    }
    let items = ids
        .into_iter()
        .map(|group_id| DuplicateGroupRead {
            group_id,
            items: members.remove(&group_id).unwrap_or_default(),
        })
        .collect();
    Ok(Json(DuplicatePage { items, next_cursor }))
}

/// `(folder_key, folder_display)` of a media path: the parent as POSIX,
/// keyed by `str.casefold()` on Windows.
fn folder_from_path(path: Option<&str>) -> (String, String) {
    let Some(path) = path.filter(|p| !p.is_empty()) else {
        return ("unknown".into(), "Unknown".into());
    };
    let display = parent_str(path, cfg!(windows)).replace('\\', "/");
    let key = if cfg!(windows) {
        omoide_ml::ram::casefold(&display)
    } else {
        display.clone()
    };
    (key, display)
}

#[derive(Default)]
struct FolderTotals {
    items: i64,
    size: i64,
    groups: HashSet<i64>,
    label: String,
}

/// A duplicate member of the stats: group id, path, size, duration.
type StatsRow = (i64, Option<String>, Option<i64>, Option<f64>);

/// `GET /api/duplicates/stats`.
pub async fn get_duplicate_stats(State(state): State<Arc<AppState>>) -> ApiResult<Json<Value>> {
    let empty = json!({
        "total_groups": 0, "total_items": 0, "total_size_bytes": 0,
        "total_reclaimable_bytes": 0, "type_breakdown": [], "top_folders": []
    });
    let mut c = state.pool().acquire().await?;
    let rows: Vec<StatsRow> = sqlx::query_as(
        "SELECT duplicatemedia.group_id, media.path, media.size, media.duration \
         FROM duplicatemedia JOIN media ON media.id = duplicatemedia.media_id",
    )
    .fetch_all(&mut *c)
    .await?;
    let mut group_counts: HashMap<i64, i64> = HashMap::new();
    for (gid, ..) in &rows {
        *group_counts.entry(*gid).or_default() += 1;
    }
    let active: HashSet<i64> = group_counts
        .iter()
        .filter(|(_, n)| **n > 1)
        .map(|(g, _)| *g)
        .collect();
    if active.is_empty() {
        return Ok(Json(empty));
    }
    let (mut total_items, mut total_size) = (0i64, 0i64);
    let mut group_sizes: HashMap<i64, Vec<i64>> = HashMap::new();
    let mut folders: Vec<(String, FolderTotals)> = Vec::new();
    let mut folder_index: HashMap<String, usize> = HashMap::new();
    let mut type_items = [0i64; 2];
    let mut type_sizes = [0i64; 2];
    let mut type_groups: [BTreeSet<i64>; 2] = Default::default();
    for (gid, path, size, duration) in &rows {
        if !active.contains(gid) {
            continue;
        }
        let size = size.unwrap_or(0);
        total_items += 1;
        total_size += size;
        group_sizes.entry(*gid).or_default().push(size);
        let t = usize::from(duration.is_some());
        type_items[t] += 1;
        type_sizes[t] += size;
        type_groups[t].insert(*gid);
        let (key, display) = folder_from_path(path.as_deref());
        let i = *folder_index.entry(key.clone()).or_insert_with(|| {
            folders.push((
                key,
                FolderTotals {
                    label: display,
                    ..Default::default()
                },
            ));
            folders.len() - 1
        });
        let f = &mut folders[i].1;
        f.items += 1;
        f.size += size;
        f.groups.insert(*gid);
    }
    let reclaimable: i64 = group_sizes
        .values()
        .filter(|s| !s.is_empty())
        .map(|s| (s.iter().sum::<i64>() - s.iter().max().copied().unwrap_or(0)).max(0))
        .sum();
    let type_breakdown: Vec<Value> = ["image", "video"]
        .iter()
        .enumerate()
        .filter(|(t, _)| type_items[*t] > 0)
        .map(|(t, name)| {
            json!({"type": name, "items": type_items[t], "groups": type_groups[t].len(),
                   "size_bytes": type_sizes[t]})
        })
        .collect();
    // `sort(key=(items, size_bytes), reverse=True)` is stable
    folders.sort_by_key(|(_, f)| std::cmp::Reverse((f.items, f.size)));
    let top: Vec<Value> = folders
        .iter()
        .take(5)
        .map(|(_, f)| {
            json!({"folder": f.label, "items": f.items, "groups": f.groups.len(),
                   "size_bytes": f.size})
        })
        .collect();
    Ok(Json(json!({
        "total_groups": active.len(),
        "total_items": total_items,
        "total_size_bytes": total_size,
        "total_reclaimable_bytes": reclaimable,
        "type_breakdown": type_breakdown,
        "top_folders": top,
    })))
}

const RESOLVE_ACTIONS: [&str; 4] = [
    "DELETE_FILES",
    "DELETE_RECORDS",
    "BLACKLIST_RECORDS",
    "MARK_NOT_DUPLICATE",
];

/// `POST /api/duplicates/resolve` (`ResolveDuplicatesRequest`): marks the
/// group's pairs as distinct, or keeps the master and resolves the other
/// members. Failed file deletions leave their members in the group.
pub async fn resolve_duplicate_group(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    bytes: Bytes,
) -> ApiResult<Json<Value>> {
    let mut checks = Checks::new();
    let body = Body::parse(&headers, &bytes, &mut checks)?;
    let group_id = body.int(&mut checks, "group_id");
    let master = body.opt_int(&mut checks, "master_media_id");
    let action = body.literal(&mut checks, "action", &RESOLVE_ACTIONS);
    checks.finish()?;
    let (group_id, master, action) = (
        group_id.unwrap_or_default(),
        master.flatten(),
        action.unwrap_or_default(),
    );
    let mut c = state.pool().acquire().await?;
    let members: Vec<(i64, String, Option<String>)> = sqlx::query_as(
        "SELECT media.id, media.path, media.thumbnail_path FROM duplicatemedia
         JOIN media ON media.id = duplicatemedia.media_id
         WHERE duplicatemedia.group_id = ? ORDER BY media.id",
    )
    .bind(group_id)
    .fetch_all(&mut *c)
    .await?;
    let member_ids: BTreeSet<i64> = members.iter().map(|(id, _, _)| *id).collect();
    if member_ids.is_empty() {
        return Err(ApiError::not_found("Duplicate group not found."));
    }
    if member_ids.len() <= 1 {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Duplicate group must contain at least two items.",
        ));
    }
    drop(c);
    let mut skipped_read_only = 0i64;
    let mut failed_files = 0i64;
    let mut deleted_files = 0i64;
    let kept_files;
    if action == "MARK_NOT_DUPLICATE" {
        let sorted: Vec<i64> = member_ids.iter().copied().collect();
        let mut tx = state.pool().begin().await?;
        let mut q = QueryBuilder::new(
            "SELECT duplicateignore.media_id_a, duplicateignore.media_id_b FROM duplicateignore \
             WHERE duplicateignore.media_id_a IN (",
        );
        let mut list = q.separated(", ");
        for id in &sorted {
            list.push_bind(*id);
        }
        q.push(") AND duplicateignore.media_id_b IN (");
        let mut list = q.separated(", ");
        for id in &sorted {
            list.push_bind(*id);
        }
        q.push(")");
        let existing: HashSet<(i64, i64)> = q
            .build_query_as::<(i64, i64)>()
            .fetch_all(&mut *tx)
            .await?
            .into_iter()
            .collect();
        for (i, a) in sorted.iter().enumerate() {
            for b in &sorted[i + 1..] {
                if existing.contains(&(*a, *b)) {
                    continue;
                }
                sqlx::query(
                    "INSERT INTO duplicateignore (media_id_a, media_id_b, created_at) VALUES (?, ?, ?)",
                )
                .bind(a)
                .bind(b)
                .bind(omoide_db::repo::utc_now())
                .execute(&mut *tx)
                .await?;
            }
        }
        delete_group(&mut tx, group_id).await?;
        tx.commit().await?;
        kept_files = members
            .iter()
            .filter(|(_, path, _)| std::path::Path::new(path).is_file())
            .count() as i64;
    } else {
        let Some(master) = master else {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "master_media_id is required.",
            ));
        };
        if !member_ids.contains(&master) {
            return Err(ApiError::not_found(
                "Master media ID not found in the specified group.",
            ));
        }
        (skipped_read_only, failed_files, deleted_files, kept_files) =
            with_session(&state, move |s, ctx| {
                use super::FileRemoval;
                let mut skipped = 0;
                let mut failed = 0;
                let mut deleted = 0;
                for (id, path, thumb) in members.iter().filter(|(id, _, _)| *id != master) {
                    match action.as_str() {
                        "DELETE_FILES" => {
                            match delete_media_file(ctx, s, *id, path, thumb.as_deref())
                                .map_err(ApiError::internal)?
                            {
                                FileRemoval::Deleted => deleted += 1,
                                FileRemoval::ReadOnly => skipped += 1,
                                FileRemoval::Failed => failed += 1,
                                FileRemoval::Missing => {}
                            }
                        }
                        "DELETE_RECORDS" => {
                            delete_record(ctx, s, *id).map_err(ApiError::internal)?;
                        }
                        _ => blacklist_record(ctx, s, *id, path).map_err(ApiError::internal)?,
                    }
                }
                let kept = members
                    .iter()
                    .filter(|(_, path, _)| std::path::Path::new(path).is_file())
                    .count() as i64;
                Ok((skipped, failed, deleted, kept))
            })
            .await?;
        if skipped_read_only == 0 && failed_files == 0 {
            let mut tx = state.pool().begin().await?;
            delete_group(&mut tx, group_id).await?;
            tx.commit().await?;
        }
    }
    let group_remaining = skipped_read_only > 0 || failed_files > 0;
    let message = if group_remaining {
        format!("Group {group_id} still contains unresolved duplicates.")
    } else {
        format!("Group {group_id} resolved successfully.")
    };
    Ok(Json(
        json!({"message": message, "skipped_read_only": skipped_read_only, "failed_files": failed_files,
               "deleted_files": deleted_files, "kept_files": kept_files, "group_remaining": group_remaining}),
    ))
}

async fn delete_group(c: &mut sqlx::SqliteConnection, group_id: i64) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM duplicatemedia WHERE duplicatemedia.group_id = ?")
        .bind(group_id)
        .execute(&mut *c)
        .await?;
    sqlx::query("DELETE FROM duplicategroup WHERE duplicategroup.id = ?")
        .bind(group_id)
        .execute(&mut *c)
        .await?;
    Ok(())
}
