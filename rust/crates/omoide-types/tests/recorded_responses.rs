//! P1-3 acceptance: every recorded Python response (P0-3,
//! `docs/rust-port/fixtures/api`, gitignored) deserializes into its Rust type
//! and serializes back to the same JSON. For typed operations (a
//! `response_model`) that includes the key order; for the hand-built dicts
//! the order is not part of the contract (see `omoide_types::extra`).
//!
//! Skips with a note when the fixtures are absent (fresh clone / CI).

#[path = "support/generated_dispatch.rs"]
mod generated_dispatch;

use omoide_types::*;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::path::PathBuf;

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../docs/rust-port/fixtures/api")
}

/// Round trip with key order (typed operations).
pub fn check<T: DeserializeOwned + Serialize>(json: &Value) -> Result<Value, String> {
    let back = roundtrip::<T>(json)?;
    same(json, &back, "$", true)?;
    Ok(back)
}

/// Round trip ignoring object key order (hand-built dicts, ORM rows).
fn check_unordered<T: DeserializeOwned + Serialize>(json: &Value) -> Result<Value, String> {
    let back = roundtrip::<T>(json)?;
    same(json, &back, "$", false)?;
    Ok(back)
}

fn roundtrip<T: DeserializeOwned + Serialize>(json: &Value) -> Result<Value, String> {
    let typed: T = serde_json::from_value(json.clone())
        .map_err(|e| format!("deserialize as {}: {e}", std::any::type_name::<T>()))?;
    serde_json::to_value(&typed).map_err(|e| format!("serialize: {e}"))
}

/// Structural equality; `ordered` also compares object key order. Numbers
/// compare by value (Python's `1e-05` is serde's `1e-5`).
/// Fields the Rust API added after the Python recordings, by object path:
/// they deserialize to their default and must be the only extra keys.
const RUST_ADDITIONS: &[(&str, &[&str])] = &[(
    // F169 (LATER-6): library counts next to the stored ones.
    "$.totals",
    &[
        "library_media",
        "library_images",
        "library_videos",
        "missing_media",
        "broken_media",
    ],
)];

fn same(a: &Value, b: &Value, path: &str, ordered: bool) -> Result<(), String> {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            let added = RUST_ADDITIONS
                .iter()
                .find(|(p, _)| *p == path)
                .map_or(&[][..], |(_, keys)| *keys);
            let kx: Vec<_> = x.keys().collect();
            let ky: Vec<_> = y
                .keys()
                .filter(|k| x.contains_key(*k) || !added.contains(&k.as_str()))
                .collect();
            let (mut sx, mut sy) = (kx.clone(), ky.clone());
            sx.sort();
            sy.sort();
            if sx != sy {
                return Err(format!("{path}: keys {sx:?} != {sy:?}"));
            }
            let order_free = generated_dispatch::ORDER_FREE_KEYSETS
                .iter()
                .any(|set| set.iter().copied().eq(sx.iter().map(|k| k.as_str())));
            if ordered && kx != ky && !order_free {
                return Err(format!("{path}: keys {kx:?} != {ky:?}"));
            }
            for k in kx {
                same(&x[k], &y[k], &format!("{path}.{k}"), ordered)?;
            }
            Ok(())
        }
        (Value::Array(x), Value::Array(y)) => {
            if x.len() != y.len() {
                return Err(format!("{path}: len {} != {}", x.len(), y.len()));
            }
            for (i, (u, v)) in x.iter().zip(y).enumerate() {
                same(u, v, &format!("{path}[{i}]"), ordered)?;
            }
            Ok(())
        }
        (Value::Number(x), Value::Number(y)) if x.as_f64() == y.as_f64() => {
            // An int must stay an int and a float a float (Python `1` vs `1.0`).
            if x.is_f64() == y.is_f64() {
                Ok(())
            } else {
                Err(format!("{path}: {x} vs {y}"))
            }
        }
        _ if a == b => Ok(()),
        _ => Err(format!("{path}: {a} != {b}")),
    }
}

/// Read-only paths `GET /api/config/` adds to `general`, computed by the
/// server from its runtime environment (`AppSettings::to_api_json`).
const COMPUTED_PATHS: [&str; 5] = [
    "database_dir",
    "omoide_dir",
    "thumb_dir",
    "models_dir",
    "database_url",
];

/// `GET/POST /api/config/`: the validating `AppSettings` deserializer, then
/// `to_api_json`, with key order. The computed paths are server-side only
/// (`models_dir` depends on the OS config dir, not on the JSON), so they are
/// compared for presence, not value.
fn check_config(json: &Value) -> Result<Value, String> {
    let settings: AppSettings =
        serde_json::from_value(json.clone()).map_err(|e| format!("deserialize: {e}"))?;
    let back = settings.to_api_json();
    let strip = |v: &Value| {
        let mut v = v.clone();
        for key in COMPUTED_PATHS {
            v["general"][key] = Value::Null;
        }
        v
    };
    same(&strip(json), &strip(&back), "$", true)?;
    Ok(back)
}

/// Operations without a response model.
fn untyped_response(op: &str, path: &str, json: &Value) -> Option<Result<Value, String>> {
    Some(match op {
        "DELETE /api/albums/{album_id}" => check_unordered::<StatusResponse>(json),
        "POST /api/faces/assign"
        | "POST /api/faces/detach"
        | "DELETE /api/faces/"
        | "POST /api/person/{person_id}/media/{media_id}/detach" => {
            check_unordered::<MessageResponse>(json)
        }
        "POST /api/blur/resolve"
        | "POST /api/lowresolution/resolve"
        | "POST /api/noexifdate/resolve"
        | "POST /api/nopersons/resolve"
        | "POST /api/shortvideos/resolve"
        | "POST /api/untagged/resolve" => check_unordered::<RemovedResponse>(json),
        "POST /api/duplicates/resolve" => check_unordered::<DuplicateResolveResponse>(json),
        "POST /api/person/{person_id}/media" => check_unordered::<AddMediaAppearanceResponse>(json),
        "POST /api/person/merge" => check_unordered::<Person>(json),
        "GET /api/config/pick-directory" => check_unordered::<PickDirectoryResponse>(json),
        "GET /api/config/profiles" => check_unordered::<ProfilesResponse>(json),
        "GET /api/config/profile-health" => check_unordered::<ProfileHealth>(json),
        "GET /api/config/ram-model" => check_unordered::<RamModelStatus>(json),
        "GET /api/version/update" => check_unordered::<VersionUpdate>(json),
        "POST /api/tasks/{task_id}/cancel" => check_unordered::<EmptyObject>(json),
        "GET /api/media/{media_id}/processors/{processor_name}" => {
            match path.rsplit('/').next().unwrap_or("") {
                "exif" => check_unordered::<Option<ExifData>>(json),
                "blur" => check_unordered::<BlurOutput>(json),
                "faces" => check_unordered::<Vec<Face>>(json),
                "auto_tagger" => check_unordered::<Vec<Tag>>(json),
                "embedding_extractor" => check_unordered::<Option<Tag>>(json),
                other => Err(format!("no type for processor {other:?}")),
            }
        }
        _ => return None,
    })
}

/// The recordings (file name, parsed JSON), or `None` without fixtures.
fn recordings() -> Option<Vec<(String, Value)>> {
    let dir = fixtures_dir();
    if !dir.join("index.json").is_file() {
        eprintln!(
            "SKIP: no recorded API fixtures in {} (run scripts/rust_port/record_api.py)",
            dir.display()
        );
        return None;
    }
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.extension().is_some_and(|x| x == "json")
                && p.file_name()
                    .is_some_and(|n| n.to_string_lossy().as_bytes()[0].is_ascii_digit())
        })
        .collect();
    files.sort();
    assert!(files.len() > 150, "only {} recordings", files.len());
    Some(
        files
            .iter()
            .map(|f| {
                let name = f.file_name().unwrap().to_string_lossy().into_owned();
                let rec = serde_json::from_str(&std::fs::read_to_string(f).unwrap()).unwrap();
                (name, rec)
            })
            .collect(),
    )
}

fn op_of(rec: &Value) -> String {
    let req = &rec["request"];
    format!(
        "{} {}",
        req["method"].as_str().unwrap(),
        req["template"].as_str().unwrap()
    )
}

/// A request body: must deserialize, and serializing it back must reproduce
/// every key the client sent (defaults may add keys).
pub fn check_request<T: DeserializeOwned + Serialize>(json: &Value) -> Result<Value, String> {
    let back = roundtrip::<T>(json)?;
    if let (Value::Object(sent), Value::Object(full)) = (json, &back) {
        for (k, v) in sent {
            match full.get(k) {
                Some(w) => same(v, w, &format!("$.{k}"), false)?,
                None => return Err(format!("$.{k}: dropped")),
            }
        }
    } else {
        same(json, &back, "$", false)?;
    }
    Ok(back)
}

#[test]
fn recorded_request_bodies() {
    let Some(recs) = recordings() else { return };
    let (mut checked, mut failures) = (0, Vec::new());
    for (name, rec) in &recs {
        let json = &rec["request"]["json"];
        if json.is_null() {
            continue;
        }
        let op = op_of(rec);
        let status = rec["response"]["status"].as_u64().unwrap();
        let result = if op == "POST /api/config/" {
            serde_json::from_value::<AppSettings>(json.clone())
                .map(|_| Value::Null)
                .map_err(|e| e.to_string())
        } else {
            match generated_dispatch::typed_request(&op, json) {
                Some(r) => r,
                None => Err("JSON body for an operation without a JSON request schema".into()),
            }
        };
        // Python rejected the body (422) <=> Rust fails to deserialize it.
        let ok = match (status == 422, result) {
            (false, Ok(_)) | (true, Err(_)) => true,
            (false, Err(e)) => {
                failures.push(format!("{name} [{op} -> {status}]: {e}"));
                false
            }
            (true, Ok(_)) => {
                failures.push(format!("{name} [{op} -> 422]: Rust accepted the body"));
                false
            }
        };
        checked += usize::from(ok);
    }
    eprintln!("{checked} request bodies checked");
    assert!(checked > 30, "only {checked} request bodies");
    assert!(
        failures.is_empty(),
        "{}",
        failures.join(
            "
"
        )
    );
}

#[test]
fn recorded_responses_round_trip() {
    let Some(recs) = recordings() else { return };
    let (mut checked, mut skipped) = (0, Vec::new());
    let mut failures = Vec::new();
    for (name, rec) in &recs {
        let op = op_of(rec);
        let path = rec["request"]["path"].as_str().unwrap();
        let status = rec["response"]["status"].as_u64().unwrap();
        let body = &rec["response"]["body"];
        if body["kind"] != "json" {
            skipped.push(format!("{op} {status} ({})", body["kind"]));
            continue;
        }
        let json = &body["json"];
        let result = if !(200..300).contains(&status) {
            if status == 422 {
                check::<HttpValidationError>(json)
            } else {
                check::<ErrorDetail>(json)
            }
        } else if op == "GET /api/config/" || op == "POST /api/config/" {
            check_config(json)
        } else if let Some(r) = generated_dispatch::typed_response(&op, json) {
            r
        } else if let Some(r) = untyped_response(&op, path, json) {
            r
        } else {
            Err("no Rust type mapped for this operation".to_owned())
        };
        match result {
            Ok(_) => checked += 1,
            Err(e) => failures.push(format!("{name} [{op} -> {status}]: {e}")),
        }
    }
    eprintln!(
        "{checked} JSON responses round-tripped; non-JSON skipped: {}",
        skipped.len()
    );
    assert!(
        failures.is_empty(),
        "{} of {} recordings failed:\n{}",
        failures.len(),
        recs.len(),
        failures.join("\n")
    );
}
