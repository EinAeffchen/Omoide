//! `app/ram_models.py`: download, verification and status of the default
//! RAM++ export; an explicitly configured model path stays local.
//!
//! The `.complete` marker (`{"revision": …, "files": {name: [size,
//! mtime_ns]}}`) is shared with the Python app, so a cache verified by either
//! side is trusted by the other without re-hashing ~0.9 GB.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::thread::JoinHandle;
use std::time::{Duration, UNIX_EPOCH};

use omoide_config::pypath;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::MlError;
use crate::download::{http_client_with_socket_timeout, http_err};

pub const MODEL_REPO: &str = "AX1Y2JP/recognize-anything-plus-model-ONNX";
pub const MODEL_REVISION: &str = "aa4ee9c6e449e9dd8b20580a938d24b38dd5fcfb";
pub const MODEL_FILE: &str = "onnx/vision_model_fp16.onnx";
pub const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(60);

/// A pinned file of the export.
#[derive(Debug, Clone, Copy)]
pub struct ModelFile {
    pub name: &'static str,
    pub size: u64,
    pub sha256: &'static str,
}

pub const REQUIRED_FILES: [ModelFile; 5] = [
    ModelFile {
        name: MODEL_FILE,
        size: 428_548_973,
        sha256: "4ab120c33d5174b794cebb9209367a301bc59e8637cb95c7c9519705acf8739c",
    },
    ModelFile {
        name: "tag_embeddings.npy",
        size: 478_894_208,
        sha256: "1beec774ad0a04341e0839bd532a7be995285e5809ed8ed6cd553d7727a68d2e",
    },
    ModelFile {
        name: "ram_tag_list.txt",
        size: 41_904,
        sha256: "5d96d2f7225527480ad773aaac76b6e5c08a18adf6eae9ca7d2ab923d5e7bd8b",
    },
    ModelFile {
        name: "ram_tag_list_threshold.txt",
        size: 22_016,
        sha256: "b6f81d0de1bc7f9c251af512c413eae976c77dbfbadf700d4e3d90510f4c6447",
    },
    ModelFile {
        name: "LICENSE",
        size: 11_306,
        sha256: "d38f4edcfb09332fa497fd3ce52bd6c13dd73fa5acb8418a47aece5a2d311f26",
    },
];

fn total_bytes() -> u64 {
    REQUIRED_FILES.iter().map(|f| f.size).sum()
}

static DOWNLOAD_LOCK: Mutex<()> = Mutex::new(());
static STATES: Mutex<Option<HashMap<String, Map<String, Value>>>> = Mutex::new(None);
static WORKERS: Mutex<Option<HashMap<String, JoinHandle<()>>>> = Mutex::new(None);

/// `ram_model_directory(model_path)`: the export root (`onnx/` files live
/// one level down).
pub fn ram_model_directory(model_path: &Path) -> PathBuf {
    let parent = model_path.parent().unwrap_or(Path::new(""));
    let is_onnx = parent
        .file_name()
        .is_some_and(|n| n.to_string_lossy().to_lowercase() == "onnx");
    if is_onnx {
        parent.parent().unwrap_or(Path::new("")).to_path_buf()
    } else {
        parent.to_path_buf()
    }
}

pub fn default_model_directory(models_dir: &Path) -> PathBuf {
    models_dir
        .join("ram")
        .join("recognize-anything-plus-model-ONNX")
}

/// `Path(configured.strip()).expanduser()`, or `None` for a blank setting.
pub fn configured_model_path(configured: Option<&str>) -> Option<PathBuf> {
    let s = configured?.trim();
    (!s.is_empty()).then(|| pypath::expand_user(&pypath::normalize(s)))
}

fn key(directory: &Path) -> String {
    pypath::resolve_path_safe(directory)
        .to_string_lossy()
        .into_owned()
}

/// `_update(directory, **changes)`: merges into the directory's state,
/// keeping first-insertion key order like a Python dict.
fn update(directory: &Path, changes: &[(&str, Value)]) {
    let mut states = STATES.lock().unwrap_or_else(|e| e.into_inner());
    let state = states
        .get_or_insert_with(HashMap::new)
        .entry(key(directory))
        .or_default();
    for (k, v) in changes {
        state.insert((*k).to_owned(), v.clone());
    }
}

fn state_of(directory: &Path) -> Map<String, Value> {
    let states = STATES.lock().unwrap_or_else(|e| e.into_inner());
    states
        .as_ref()
        .and_then(|s| s.get(&key(directory)))
        .cloned()
        .unwrap_or_default()
}

/// `(st_size, st_mtime_ns)` as Python reports them.
fn stamp(path: &Path) -> std::io::Result<(u64, i128)> {
    let meta = std::fs::metadata(path)?;
    let mtime = meta.modified()?;
    let ns = match mtime.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_nanos() as i128,
        Err(e) => -(e.duration().as_nanos() as i128),
    };
    Ok((meta.len(), ns))
}

/// `_read_marker`: the `files` dict of a marker for the pinned revision.
fn read_marker(directory: &Path) -> Map<String, Value> {
    let Ok(text) = std::fs::read_to_string(directory.join(".complete")) else {
        return Map::new();
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(marker))
            if marker.get("revision").and_then(Value::as_str) == Some(MODEL_REVISION) =>
        {
            match marker.get("files") {
                Some(Value::Object(files)) => files.clone(),
                _ => Map::new(),
            }
        }
        _ => Map::new(),
    }
}

/// Python's `marker.get(name) == [size, mtime_ns]` (ints compare equal to
/// integral floats).
fn marker_matches(entry: Option<&Value>, size: u64, mtime_ns: i128) -> bool {
    let num = |v: &Value| -> Option<i128> {
        v.as_i64()
            .map(i128::from)
            .or_else(|| v.as_u64().map(i128::from))
            .or_else(|| v.as_f64().filter(|f| f.fract() == 0.0).map(|f| f as i128))
    };
    match entry.and_then(Value::as_array).map(Vec::as_slice) {
        Some([s, m]) => num(s) == Some(i128::from(size)) && num(m) == Some(mtime_ns),
        _ => false,
    }
}

fn unchanged(path: &Path, file: &ModelFile, marker: &Map<String, Value>) -> bool {
    match stamp(path) {
        Ok((size, mtime)) => {
            size == file.size && marker_matches(marker.get(file.name), size, mtime)
        }
        Err(_) => false,
    }
}

fn sha256_hex(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex(&hasher.finalize()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn valid_file(path: &Path, file: &ModelFile, marker: &Map<String, Value>) -> bool {
    if unchanged(path, file, marker) {
        return true;
    }
    match std::fs::metadata(path) {
        Ok(meta) if meta.len() == file.size => sha256_hex(path).is_ok_and(|h| h == file.sha256),
        _ => false,
    }
}

/// `_download_file`: streams into `<name>.part` with a size cap and SHA-256
/// check, publishing progress; the temporary file is removed on failure.
fn download_file(
    client: &reqwest::blocking::Client,
    directory: &Path,
    file: &ModelFile,
    completed: u64,
) -> Result<(), MlError> {
    let destination = directory.join(file.name);
    let io = |source| MlError::Io {
        path: destination.clone(),
        source,
    };
    if let Some(parent) = destination.parent() {
        std::fs::create_dir_all(parent).map_err(io)?;
    }
    let mut tmp_name = destination.as_os_str().to_owned();
    tmp_name.push(".part");
    let temporary = PathBuf::from(tmp_name);
    let url = format!(
        "https://huggingface.co/{MODEL_REPO}/resolve/{MODEL_REVISION}/{}",
        file.name
    );
    tracing::info!("Downloading RAM++ file {} ({} bytes)", file.name, file.size);
    let result = (|| -> Result<(), MlError> {
        let mut response = client
            .get(&url)
            .send()
            .and_then(reqwest::blocking::Response::error_for_status)
            .map_err(|e| http_err(&url, e))?;
        let mut output = std::fs::File::create(&temporary).map_err(io)?;
        let mut digest = Sha256::new();
        let mut downloaded = 0u64;
        let mut chunk = vec![0u8; 1 << 20];
        loop {
            let n = response.read(&mut chunk).map_err(|e| http_err(&url, e))?;
            if n == 0 {
                break;
            }
            downloaded += n as u64;
            if downloaded > file.size {
                return Err(MlError::Model(format!(
                    "RAM++ download size mismatch: {}",
                    file.name
                )));
            }
            output.write_all(&chunk[..n]).map_err(io)?;
            digest.update(&chunk[..n]);
            update(
                directory,
                &[("downloaded_bytes", json!(completed + downloaded))],
            );
        }
        output.flush().map_err(io)?;
        drop(output);
        if downloaded != file.size || hex(&digest.finalize()) != file.sha256 {
            return Err(MlError::Model(format!(
                "RAM++ download verification failed: {}",
                file.name
            )));
        }
        std::fs::rename(&temporary, &destination).map_err(io)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}

/// `json.dumps(marker)` with Python's default separators.
fn marker_json(files: &[(&str, u64, i128)]) -> String {
    let entries: Vec<String> = files
        .iter()
        .map(|(name, size, mtime)| format!("{}: [{size}, {mtime}]", Value::from(*name)))
        .collect();
    format!(
        "{{\"revision\": {}, \"files\": {{{}}}}}",
        Value::from(MODEL_REVISION),
        entries.join(", ")
    )
}

/// `ensure_ram_model_files(models_dir)`: fetches missing or corrupt files once
/// (atomic writes, pinned checksums), refreshes the marker and returns the
/// model path. Completed caches work offline.
pub fn ensure_ram_model_files(models_dir: &Path) -> Result<PathBuf, MlError> {
    let directory = default_model_directory(models_dir);
    let _guard = DOWNLOAD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    update(
        &directory,
        &[
            ("status", json!("downloading")),
            ("downloaded_bytes", json!(0)),
            ("total_bytes", json!(total_bytes())),
            ("current_file", Value::Null),
            ("error", Value::Null),
        ],
    );
    let result = (|| -> Result<(), MlError> {
        let marker = read_marker(&directory);
        let mut client = None;
        let mut completed = 0u64;
        for file in &REQUIRED_FILES {
            update(&directory, &[("current_file", json!(file.name))]);
            if !valid_file(&directory.join(file.name), file, &marker) {
                if client.is_none() {
                    client = Some(http_client_with_socket_timeout(DOWNLOAD_TIMEOUT)?);
                }
                download_file(
                    client.as_ref().expect("client"),
                    &directory,
                    file,
                    completed,
                )?;
            }
            completed += file.size;
            update(&directory, &[("downloaded_bytes", json!(completed))]);
        }
        let mut verified = Vec::with_capacity(REQUIRED_FILES.len());
        for file in &REQUIRED_FILES {
            let path = directory.join(file.name);
            let (size, mtime) = stamp(&path).map_err(|source| MlError::Io { path, source })?;
            verified.push((file.name, size, mtime));
        }
        let temporary = directory.join(".complete.part");
        let io = |source| MlError::Io {
            path: temporary.clone(),
            source,
        };
        std::fs::write(&temporary, marker_json(&verified)).map_err(io)?;
        std::fs::rename(&temporary, directory.join(".complete")).map_err(io)
    })();
    if let Err(error) = &result {
        update(
            &directory,
            &[
                ("status", json!("error")),
                ("error", json!(error.to_string())),
            ],
        );
        result?;
    }
    update(
        &directory,
        &[
            ("status", json!("ready")),
            ("current_file", Value::Null),
            ("error", Value::Null),
        ],
    );
    tracing::info!("RAM++ model files ready at {}", directory.display());
    Ok(directory.join(MODEL_FILE))
}

/// `resolve_ram_model_path(tagging.ram_model_path, models_dir)`.
pub fn resolve_ram_model_path(
    configured: Option<&str>,
    models_dir: &Path,
) -> Result<PathBuf, MlError> {
    match configured_model_path(configured) {
        Some(path) => Ok(path),
        None => ensure_ram_model_files(models_dir),
    }
}

/// `ram_model_status(models_dir, configured_path)`: the
/// `GET /api/config/ram-model` body, keys in Python's order.
pub fn ram_model_status(models_dir: &Path, configured: Option<&str>) -> Map<String, Value> {
    if let Some(path) = configured_model_path(configured) {
        let directory = ram_model_directory(&path);
        let required = [
            path.clone(),
            directory.join("tag_embeddings.npy"),
            directory.join("ram_tag_list.txt"),
            directory.join("ram_tag_list_threshold.txt"),
        ];
        let missing = required.iter().find(|p| !p.is_file());
        let mut out = Map::new();
        out.insert(
            "status".into(),
            json!(if missing.is_some() { "error" } else { "ready" }),
        );
        out.insert("mode".into(), json!("custom"));
        out.insert(
            "error".into(),
            missing.map_or(Value::Null, |m| {
                json!(format!("Model file not found: {}", m.display()))
            }),
        );
        return out;
    }
    let directory = default_model_directory(models_dir);
    let mut state = state_of(&directory);
    if matches!(
        state.get("status").and_then(Value::as_str),
        Some("downloading" | "error")
    ) {
        state.insert("mode".into(), json!("automatic"));
        return state;
    }
    let marker = read_marker(&directory);
    let ready = REQUIRED_FILES
        .iter()
        .all(|f| unchanged(&directory.join(f.name), f, &marker));
    let mut out = Map::new();
    out.insert("status".into(), json!(if ready { "ready" } else { "idle" }));
    out.insert("mode".into(), json!("automatic"));
    out.insert(
        "downloaded_bytes".into(),
        json!(if ready { total_bytes() } else { 0 }),
    );
    out.insert("total_bytes".into(), json!(total_bytes()));
    out.insert("error".into(), Value::Null);
    out
}

/// `prepare_ram_model_in_background`: starts one download worker per
/// directory unless the files are ready or a custom model is configured.
pub fn prepare_ram_model_in_background(models_dir: &Path, configured: Option<&str>) {
    if configured_model_path(configured).is_some() {
        return;
    }
    if ram_model_status(models_dir, None)
        .get("status")
        .and_then(Value::as_str)
        == Some("ready")
    {
        return;
    }
    let directory = default_model_directory(models_dir);
    let k = key(&directory);
    let mut workers = WORKERS.lock().unwrap_or_else(|e| e.into_inner());
    let workers = workers.get_or_insert_with(HashMap::new);
    if workers.get(&k).is_some_and(|w| !w.is_finished()) {
        return;
    }
    {
        let mut states = STATES.lock().unwrap_or_else(|e| e.into_inner());
        let mut state = Map::new();
        state.insert("status".into(), json!("downloading"));
        state.insert("downloaded_bytes".into(), json!(0));
        state.insert("total_bytes".into(), json!(total_bytes()));
        state.insert("error".into(), Value::Null);
        states
            .get_or_insert_with(HashMap::new)
            .insert(k.clone(), state);
    }
    let models_dir = models_dir.to_path_buf();
    let worker = std::thread::Builder::new()
        .name("ram-model-download".into())
        .spawn(move || {
            if let Err(e) = ensure_ram_model_files(&models_dir) {
                tracing::error!("RAM++ model download failed; tagging will retry on next use: {e}");
            }
        });
    match worker {
        Ok(handle) => {
            workers.insert(k, handle);
        }
        Err(e) => {
            tracing::error!("RAM++ model download failed; tagging will retry on next use: {e}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_matches_pythons_json() {
        let text = marker_json(&[
            (
                "onnx/vision_model_fp16.onnx",
                428548973,
                1796527998158369000,
            ),
            ("LICENSE", 11306, 1),
        ]);
        assert_eq!(
            text,
            "{\"revision\": \"aa4ee9c6e449e9dd8b20580a938d24b38dd5fcfb\", \"files\": {\"onnx/vision_model_fp16.onnx\": [428548973, 1796527998158369000], \"LICENSE\": [11306, 1]}}"
        );
        let parsed: Value = serde_json::from_str(&text).unwrap();
        let files = parsed["files"].as_object().unwrap();
        assert!(marker_matches(files.get("LICENSE"), 11306, 1));
        assert!(!marker_matches(files.get("LICENSE"), 11306, 2));
        assert!(marker_matches(Some(&json!([5.0, 7])), 5, 7));
    }

    #[test]
    fn model_directory_and_custom_status() {
        assert_eq!(
            ram_model_directory(Path::new("/m/x/ONNX/model.onnx")),
            PathBuf::from("/m/x")
        );
        assert_eq!(
            ram_model_directory(Path::new("/m/x/model.onnx")),
            PathBuf::from("/m/x")
        );
        assert_eq!(configured_model_path(Some("   ")), None);
        let dir = std::env::temp_dir().join(format!("omoide-ram-status-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let model = dir.join("model.onnx");
        std::fs::write(&model, b"x").unwrap();
        let status = ram_model_status(&dir, Some(&format!(" {} ", model.display())));
        assert_eq!(status["status"], "error");
        assert_eq!(status["mode"], "custom");
        let missing = dir.join("tag_embeddings.npy");
        assert_eq!(
            status["error"],
            format!("Model file not found: {}", missing.display())
        );
        for name in [
            "tag_embeddings.npy",
            "ram_tag_list.txt",
            "ram_tag_list_threshold.txt",
        ] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        let status = ram_model_status(&dir, Some(&model.display().to_string()));
        assert_eq!(
            serde_json::to_string(&status).unwrap(),
            r#"{"status":"ready","mode":"custom","error":null}"#
        );
        // The automatic cache is idle without a marker.
        let auto = ram_model_status(&dir, None);
        assert_eq!(auto["status"], "idle");
        assert_eq!(
            auto.keys().collect::<Vec<_>>(),
            ["status", "mode", "downloaded_bytes", "total_bytes", "error"]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
