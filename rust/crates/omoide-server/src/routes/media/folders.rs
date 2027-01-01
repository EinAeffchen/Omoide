//! `app/api/media/folders.py`: browsing media by folder (paths are the
//! stored ones with forward slashes, so the root level is the drives).

use std::collections::HashMap;
use std::sync::Arc;

use axum::Json;
use axum::extract::{RawQuery, State};
use serde::Serialize;

use crate::error::{ApiError, ApiResult};
use crate::params::{Checks, QueryMap};
use crate::state::AppState;

/// `normalize_relative_path`: forward slashes, no empty segments, `.`/`..`
/// rejected.
pub fn normalize_relative_path(value: Option<&str>) -> ApiResult<String> {
    let Some(value) = value else {
        return Ok(String::new());
    };
    let replaced = value.replace('\\', "/");
    let normalized = replaced.trim_matches('/');
    if normalized.is_empty() {
        return Ok(String::new());
    }
    let parts: Vec<&str> = normalized.split('/').filter(|s| !s.is_empty()).collect();
    if parts.iter().any(|p| *p == ".." || *p == ".") {
        return Err(ApiError::bad_request("Invalid folder path"));
    }
    Ok(parts.join("/"))
}

#[derive(Debug, Serialize)]
pub struct MediaFolderPreview {
    pub id: i64,
    pub path: String,
    pub filename: String,
    pub thumbnail_path: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct MediaFolderEntry {
    pub path: String,
    pub name: String,
    pub parent_path: Option<String>,
    pub depth: usize,
    pub media_count: i64,
    pub subfolder_count: i64,
    pub previews: Vec<MediaFolderPreview>,
}

#[derive(Debug, Serialize)]
pub struct MediaFolderBreadcrumb {
    pub name: String,
    pub path: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct MediaFolderListing {
    pub current_path: Option<String>,
    pub parent_path: Option<String>,
    pub depth: usize,
    pub direct_media_count: i64,
    pub folders: Vec<MediaFolderEntry>,
    pub breadcrumbs: Vec<MediaFolderBreadcrumb>,
}

/// The stored path in the form of [`normalize_relative_path`]: forward
/// slashes, no leading one.
pub const RELATIVE_PATH: &str = "ltrim(replace(media.path, '\\', '/'), '/')";

/// `GET /api/media/folders?parent=&preview_limit=`.
pub async fn list_media_folders(
    State(state): State<Arc<AppState>>,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<MediaFolderListing>> {
    let q = QueryMap::parse(query.as_deref());
    let mut checks = Checks::new();
    let parent = q.get("parent").map(str::to_owned);
    let preview_limit = checks.query_int_in(&q, "preview_limit", 4, Some(0), Some(12));
    checks.finish()?;
    let preview_limit = preview_limit.unwrap_or(4);
    let normalized_parent = normalize_relative_path(parent.as_deref())?;
    let parent_parts: Vec<String> = normalized_parent
        .split('/')
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();

    // The SQL SQLAlchemy builds for the route (literals inlined).
    let np = RELATIVE_PATH;
    let (where_parent, rel) = if normalized_parent.is_empty() {
        (String::new(), np.to_owned())
    } else {
        (
            format!("{np} LIKE ? AND "),
            format!(
                "substr({np}, {})",
                normalized_parent.chars().count() as i64 + 2
            ),
        )
    };
    let like = format!("{normalized_parent}/%");
    let slash = format!("instr({rel}, '/')");
    let first_seg = format!("substr({rel}, 1, {slash} - 1)");
    let rest = format!("substr({rel}, {slash} + 1)");
    let rest_slash = format!("instr({rest}, '/')");
    let second_seg =
        format!("CASE WHEN ({rest_slash} > 0) THEN substr({rest}, 1, {rest_slash} - 1) END");

    let pool = state.pool();
    let parent_bind: Option<String> = (!normalized_parent.is_empty()).then(|| like.clone());
    let mut count_q = sqlx::query_as::<_, (i64,)>(sqlx::AssertSqlSafe(format!(
        "SELECT count(media.id) FROM media WHERE {where_parent}{slash} = 0"
    )));
    let mut folders_q = sqlx::query_as::<_, (String, i64, i64)>(sqlx::AssertSqlSafe(format!(
        "SELECT {first_seg} AS name, count(media.id) AS media_count,          count(DISTINCT {second_seg}) AS subfolder_count FROM media          WHERE {where_parent}{slash} > 0 GROUP BY {first_seg}"
    )));
    if let Some(like) = &parent_bind {
        count_q = count_q.bind(like.clone());
        folders_q = folders_q.bind(like.clone());
    }
    let (direct_media_count,) = count_q.fetch_one(&pool).await?;
    let folder_rows = folders_q.fetch_all(&pool).await?;

    let mut previews: HashMap<String, Vec<MediaFolderPreview>> = HashMap::new();
    if preview_limit > 0 && !folder_rows.is_empty() {
        let sql = format!(
            "SELECT anon_1.id, anon_1.path, anon_1.filename, anon_1.thumbnail_path, \
             anon_1.folder_name FROM (SELECT media.id AS id, media.path AS path, \
             media.filename AS filename, media.thumbnail_path AS thumbnail_path, \
             {first_seg} AS folder_name, row_number() OVER (PARTITION BY {first_seg} \
             ORDER BY media.created_at DESC, media.id DESC) AS rn FROM media \
             WHERE {where_parent}{slash} > 0) AS anon_1 WHERE anon_1.rn <= ? \
             ORDER BY anon_1.folder_name, anon_1.rn"
        );
        let mut q = sqlx::query_as::<_, (i64, String, String, Option<String>, String)>(
            sqlx::AssertSqlSafe(sql),
        );
        if let Some(like) = &parent_bind {
            q = q.bind(like.clone());
        }
        let rows = q.bind(preview_limit).fetch_all(&pool).await?;
        for (id, path, filename, thumbnail_path, folder) in rows {
            previews
                .entry(folder)
                .or_default()
                .push(MediaFolderPreview {
                    id,
                    path,
                    filename,
                    thumbnail_path,
                });
        }
    }

    let folder_parent_path = (!parent_parts.is_empty()).then(|| parent_parts.join("/"));
    let mut folders: Vec<MediaFolderEntry> = folder_rows
        .into_iter()
        .map(|(name, media_count, subfolder_count)| {
            let mut path_parts = parent_parts.clone();
            path_parts.push(name.clone());
            MediaFolderEntry {
                path: path_parts.join("/"),
                previews: previews.remove(&name).unwrap_or_default(),
                name,
                parent_path: folder_parent_path.clone(),
                depth: parent_parts.len() + 1,
                media_count,
                subfolder_count,
            }
        })
        .collect();
    folders.sort_by_key(|f| f.name.to_lowercase());

    let breadcrumbs = (0..parent_parts.len())
        .map(|i| {
            let path = parent_parts[..=i].join("/");
            MediaFolderBreadcrumb {
                name: parent_parts[i].clone(),
                path: (!path.is_empty()).then_some(path),
            }
        })
        .collect();
    let parent_path = parent_parts
        .split_last()
        .map(|(_, rest)| rest.join("/"))
        .filter(|p| !p.is_empty());
    Ok(Json(MediaFolderListing {
        current_path: folder_parent_path,
        parent_path,
        depth: parent_parts.len(),
        direct_media_count,
        folders,
        breadcrumbs,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_paths() {
        assert_eq!(normalize_relative_path(None).unwrap(), "");
        assert_eq!(
            normalize_relative_path(Some("D:\\OneDrive\\\\Fotos\\")).unwrap(),
            "D:/OneDrive/Fotos"
        );
        assert_eq!(normalize_relative_path(Some("//")).unwrap(), "");
        assert!(normalize_relative_path(Some("a/../b")).is_err());
    }
}
