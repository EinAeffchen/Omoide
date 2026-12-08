//! `app/api/media/geotagging.py`: media without a location for the map
//! editor, by folder, with whether a location may be written into each.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use axum::Json;
use axum::extract::{RawQuery, State};
use omoide_config::AppSettings;
use omoide_config::RAW_SUFFIXES;
use serde::Serialize;
use sqlx::{QueryBuilder, Sqlite};

use crate::error::{ApiError, ApiResult};
use crate::models::{CursorPage, MediaPreview, MediaPreviewRow, PREVIEW_COLUMNS};
use crate::pagination::{KeyKind, Page, SortKey, paginate};
use crate::params::{Checks, QueryMap};
use crate::state::AppState;

const SORTS: [&str; 4] = ["latest", "newest", "oldest", "path"];

fn sort_keys(sort: &str) -> [SortKey; 2] {
    match sort {
        "latest" => [
            SortKey::new("media.inserted_at", false, KeyKind::DateTime),
            SortKey::new("media.id", false, KeyKind::Int),
        ],
        "newest" => [
            SortKey::new("media.created_at", false, KeyKind::DateTime),
            SortKey::new("media.id", false, KeyKind::Int),
        ],
        "oldest" => [
            SortKey::new("media.created_at", true, KeyKind::DateTime),
            SortKey::new("media.id", true, KeyKind::Int),
        ],
        _ => [
            SortKey::new("media.path", true, KeyKind::Text),
            SortKey::new("media.id", true, KeyKind::Int),
        ],
    }
}

/// `_missing_geo_select`: present media without coordinates (also those
/// without an EXIF row).
const MISSING_GEO_FROM: &str = "FROM media LEFT OUTER JOIN exifdata ON exifdata.media_id = media.id \
     WHERE exifdata.lat IS NULL AND media.missing_since IS NULL";

const NORMALIZED_PATH: &str = "replace(media.path, '\\', '/')";

/// `_normalize_folder`.
fn normalize_folder(value: &str) -> String {
    let replaced = value.replace('\\', "/");
    let normalized = replaced.trim_end_matches('/');
    if normalized.is_empty() {
        "/".into()
    } else {
        normalized.into()
    }
}

fn escape_like(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

/// Python's `strerror` for the common write errors.
fn strerror(e: &std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::PermissionDenied => "Permission denied".into(),
        std::io::ErrorKind::NotFound => "No such file or directory".into(),
        _ => e.to_string(),
    }
}

fn write_locations(settings: &AppSettings) -> bool {
    settings.general.write_location_to_files || settings.general.write_xmp_sidecars
}

/// `_write_block_reason(path)`: why a location cannot be written into the
/// file (or its sidecar), checked by opening for update without writing.
pub fn write_block_reason(settings: &AppSettings, path: &Path) -> Option<String> {
    let general = &settings.general;
    if let Err(e) = general.ensure_media_path_writable(path) {
        return Some(e.to_string());
    }
    let is_raw = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy().to_lowercase()))
        .is_some_and(|s| RAW_SUFFIXES.contains(&s.as_str()));
    if general.write_xmp_sidecars || is_raw {
        let target = omoide_media::xmp::sidecar_path(path);
        if let Err(e) = general.ensure_media_path_writable(&target) {
            return Some(format!("Cannot write XMP sidecar ({e})."));
        }
        let probe = if target.exists() {
            std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&target)
                .map(drop)
        } else {
            let dir = target.parent().map(Path::to_path_buf).unwrap_or_default();
            probe_directory(&dir)
        };
        return probe
            .err()
            .map(|e| format!("Cannot write XMP sidecar ({e})."));
    }
    match std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
    {
        Ok(_) => None,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Some("The file no longer exists.".into())
        }
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => Some(format!(
            "The OS denies write access to this file ({}).",
            strerror(&e)
        )),
        Err(e) => Some(format!(
            "The file cannot be opened for writing ({}).",
            strerror(&e)
        )),
    }
}

/// `tempfile.TemporaryFile(dir=…)`: creates and removes a file there.
fn probe_directory(dir: &Path) -> std::io::Result<()> {
    let name = dir.join(format!(".omoide-probe-{}", std::process::id()));
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&name)?;
    drop(file);
    std::fs::remove_file(&name)
}

/// `_probe_all`: the probes on up to 8 threads, in order.
fn probe_all(settings: Arc<AppSettings>, paths: Vec<String>) -> Vec<Option<String>> {
    let mut out: Vec<Option<String>> = vec![None; paths.len()];
    let next = std::sync::atomic::AtomicUsize::new(0);
    let results = std::sync::Mutex::new(&mut out);
    std::thread::scope(|scope| {
        for _ in 0..8.min(paths.len()) {
            scope.spawn(|| {
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(p) = paths.get(i) else { break };
                    let reason = write_block_reason(&settings, Path::new(p));
                    results.lock().unwrap_or_else(|e| e.into_inner())[i] = reason;
                }
            });
        }
    });
    out
}

async fn probe(settings: Arc<AppSettings>, paths: Vec<String>) -> ApiResult<Vec<Option<String>>> {
    tokio::task::spawn_blocking(move || probe_all(settings, paths))
        .await
        .map_err(ApiError::internal)
}

/// `MissingGeoMedia`.
#[derive(Debug, Serialize)]
pub struct MissingGeoMedia {
    #[serde(flatten)]
    pub media: MediaPreview,
    pub write_block_reason: Option<String>,
}

/// `GET /api/media/missing-geo`.
pub async fn get_missing_geo(
    State(state): State<Arc<AppState>>,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<CursorPage<MissingGeoMedia>>> {
    let q = QueryMap::parse(query.as_deref());
    let mut checks = Checks::new();
    let folder = q.get("folder").map(str::to_owned);
    let sort = checks.query_literal(&q, "sort", &SORTS, "latest");
    let cursor = q.get("cursor").map(str::to_owned);
    let limit = checks.query_int_in(&q, "limit", 100, Some(1), Some(200));
    checks.finish()?;
    let (sort, limit) = (sort.unwrap_or_default(), limit.unwrap_or(100));

    let prefix = folder
        .filter(|f| !f.is_empty())
        .map(|f| format!("{}/", normalize_folder(&f).trim_end_matches('/')));
    let bind = |b: &mut QueryBuilder<Sqlite>| {
        if let Some(prefix) = &prefix {
            b.push(format!(" AND {NORMALIZED_PATH} LIKE "))
                .push_bind(format!("{}%", escape_like(prefix)))
                .push(" ESCAPE '\\'");
        }
    };
    let mut c = state.pool().acquire().await?;
    let (rows, next_cursor) = paginate::<MediaPreviewRow>(
        &mut c,
        PREVIEW_COLUMNS,
        MISSING_GEO_FROM,
        bind,
        Page {
            keys: &sort_keys(&sort),
            cursor: cursor.as_deref(),
            limit,
            tag: &sort,
        },
    )
    .await?;
    drop(c);
    let settings = state.settings();
    let reasons = if write_locations(&settings) && !rows.is_empty() {
        probe(settings, rows.iter().map(|r| r.path.clone()).collect()).await?
    } else {
        vec![None; rows.len()]
    };
    Ok(Json(CursorPage {
        items: rows
            .into_iter()
            .zip(reasons)
            .map(|(row, write_block_reason)| MissingGeoMedia {
                media: row.into(),
                write_block_reason,
            })
            .collect(),
        next_cursor,
    }))
}

#[derive(Debug, Serialize)]
pub struct MissingGeoFolder {
    pub path: String,
    pub name: String,
    pub depth: usize,
    pub media_count: i64,
    pub write_status: Option<&'static str>,
    pub write_block_reason: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct MissingGeoFolders {
    pub folders: Vec<MissingGeoFolder>,
    pub write_to_files: bool,
}

/// `_ancestors`: the directory and its parents up to the media directory
/// containing it.
fn ancestors(directory: &str, bases: &[String]) -> Vec<String> {
    let folded = directory.to_lowercase();
    for base in bases {
        let base_folded = base.to_lowercase();
        let inside = folded == base_folded
            || folded.starts_with(&format!("{}/", base_folded.trim_end_matches('/')));
        if inside {
            let mut chain = vec![base.clone()];
            let tail: String = directory.chars().skip(base.chars().count()).collect();
            let rest = tail.trim_matches('/');
            if !rest.is_empty() {
                for segment in rest.split('/') {
                    let last = chain.last().cloned().unwrap_or_default();
                    chain.push(format!("{}/{segment}", last.trim_end_matches('/')));
                }
            }
            return chain;
        }
    }
    vec![directory.to_string()]
}

/// `GET /api/media/missing-geo/folders`: the folders holding media
/// without a location, as a tree under each media directory.
pub async fn get_missing_geo_folders(
    State(state): State<Arc<AppState>>,
) -> ApiResult<Json<MissingGeoFolders>> {
    let dir_expr = format!("rtrim({NORMALIZED_PATH}, replace({NORMALIZED_PATH}, '/', ''))");
    let rows: Vec<(String, i64, String, String)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {dir_expr} AS dir, count(media.id), min(media.path), max(media.path) \
         {MISSING_GEO_FROM} GROUP BY {dir_expr}"
    )))
    .fetch_all(&state.pool())
    .await?;
    let settings = state.settings();
    let write_to_files = write_locations(&settings);
    let leaves: Vec<(String, i64)> = rows
        .iter()
        .map(|(d, n, _, _)| (normalize_folder(d), *n))
        .collect();
    // The first and last file stand in for their folder.
    let reasons: Vec<[Option<String>; 2]> = if write_to_files {
        let paths = rows
            .iter()
            .flat_map(|(_, _, first, last)| [first.clone(), last.clone()])
            .collect();
        let probed = probe(settings.clone(), paths).await?;
        probed
            .chunks(2)
            .map(|p| [p[0].clone(), p.get(1).cloned().flatten()])
            .collect()
    } else {
        Vec::new()
    };

    let mut bases: Vec<String> = settings
        .general
        .resolved_media_dirs()
        .into_iter()
        .map(|(base, _)| normalize_folder(&path_text(&base)))
        .collect();
    bases.sort_by_key(|b| std::cmp::Reverse(b.chars().count()));

    let mut order: Vec<(String, usize)> = Vec::new();
    let mut depth_of: HashMap<String, usize> = HashMap::new();
    let mut counts: HashMap<String, i64> = HashMap::new();
    let mut leaf_reasons: HashMap<String, Vec<Option<String>>> = HashMap::new();
    for (index, (directory, count)) in leaves.iter().enumerate() {
        for (depth, path) in ancestors(directory, &bases).into_iter().enumerate() {
            if !depth_of.contains_key(&path) {
                depth_of.insert(path.clone(), depth);
                order.push((path.clone(), depth));
            }
            *counts.entry(path.clone()).or_default() += count;
            if write_to_files {
                leaf_reasons
                    .entry(path)
                    .or_default()
                    .extend(reasons[index].iter().cloned());
            }
        }
    }

    let mut folders: Vec<MissingGeoFolder> = order
        .into_iter()
        .map(|(path, depth)| {
            let (mut status, mut reason) = (None, None);
            if write_to_files {
                let below = leaf_reasons.get(&path).cloned().unwrap_or_default();
                let blocked: Vec<&String> = below.iter().flatten().collect();
                if blocked.is_empty() {
                    status = Some("writable");
                } else if blocked.len() == below.len() {
                    status = Some("blocked");
                    let first = blocked[0];
                    reason = Some(if blocked.iter().all(|r| *r == first) {
                        first.clone()
                    } else {
                        "None of the files in these folders can be written.".into()
                    });
                } else {
                    status = Some("mixed");
                    reason = Some("Some files in here are write-protected.".into());
                }
            }
            MissingGeoFolder {
                name: if depth == 0 {
                    path.clone()
                } else {
                    path.rsplit('/').next().unwrap_or_default().to_string()
                },
                media_count: counts.get(&path).copied().unwrap_or_default(),
                path,
                depth,
                write_status: status,
                write_block_reason: reason,
            }
        })
        .collect();
    folders.sort_by_cached_key(|f| f.path.split('/').map(str::to_lowercase).collect::<Vec<_>>());
    Ok(Json(MissingGeoFolders {
        folders,
        write_to_files,
    }))
}

/// `str(path)`.
fn path_text(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_chains() {
        let bases = vec!["D:/Fotos/Private".to_string(), "D:/Fotos".to_string()];
        assert_eq!(
            ancestors("D:/Fotos/a/b", &bases),
            ["D:/Fotos", "D:/Fotos/a", "D:/Fotos/a/b"]
        );
        assert_eq!(ancestors("d:/fotos/Private", &bases), ["D:/Fotos/Private"]);
        assert_eq!(ancestors("E:/x", &bases), ["E:/x"]);
        assert_eq!(normalize_folder("D:\\x\\"), "D:/x");
        assert_eq!(normalize_folder("/"), "/");
        assert_eq!(escape_like("a_b%c\\"), "a\\_b\\%c\\\\");
    }
}
