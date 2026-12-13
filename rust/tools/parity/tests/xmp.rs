//! P3-5: XMP sidecars against Python (`out/xmp/xmp.json` from
//! `dump_xmp_fixtures.py`): ElementTree parse + serialize byte for byte,
//! `read_tree`, `values`, `coordinate`, `import_sidecar` sequences (fields,
//! `ExifData` columns, `xmp_state` including the mtime stamp),
//! `export_sidecar` bytes and rewrite behaviour, the RAW GPS sidecar, and
//! `link_derivatives`.
//!
//! `cargo test -p parity --release --test xmp -- --ignored --nocapture`.

use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

use omoide_media::xmp::{
    DerivativeMedia, Element, XmpError, XmpExif, XmpMedia, coordinate, export_sidecar,
    import_sidecar, link_derivatives, parse, read_tree, serialize, values, write_gps_sidecar,
};
use parity::fixtures_dir;
use serde_json::{Map, Value, json};

fn error_kind(e: &XmpError) -> &'static str {
    match e {
        XmpError::Parse(_) => "ParseError",
        XmpError::Value(_) => "ValueError",
        XmpError::Permission(_) => "PermissionError",
        XmpError::Io(_) => "OSError",
    }
}

/// Python's exception class name, folded to what the port distinguishes.
fn py_kind(name: &str) -> &str {
    match name {
        "ReadOnlyMediaError" | "MediaPathNotMountedError" => "PermissionError",
        other => other,
    }
}

fn set_mtime(path: &Path, ns: u64) {
    let file = std::fs::File::options().write(true).open(path).unwrap();
    file.set_modified(UNIX_EPOCH + Duration::from_nanos(ns))
        .unwrap();
}

fn mtime(path: &Path) -> u64 {
    let m = std::fs::metadata(path).unwrap().modified().unwrap();
    m.duration_since(UNIX_EPOCH).unwrap().as_nanos() as u64
}

fn media_from(spec: &Value, path: &Path) -> XmpMedia {
    let s = |k: &str| spec.get(k).and_then(Value::as_str).map(str::to_owned);
    XmpMedia {
        path: path.to_string_lossy().into_owned(),
        rating: spec.get("rating").and_then(Value::as_i64),
        is_favorite: spec
            .get("is_favorite")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        label: s("label"),
        title: s("title"),
        description: s("description"),
        tags: spec
            .get("tags")
            .and_then(Value::as_array)
            .map(|a| a.iter().map(|t| t.as_str().unwrap().to_owned()).collect())
            .unwrap_or_default(),
        exif: spec.get("exif").map(|e| XmpExif {
            lat: e.get("lat").and_then(Value::as_f64),
            lon: e.get("lon").and_then(Value::as_f64),
            city: e.get("city").and_then(Value::as_str).map(str::to_owned),
            country: e.get("country").and_then(Value::as_str).map(str::to_owned),
            location_set_manually: false,
            extracted: e.get("extracted").and_then(Value::as_bool).unwrap_or(false),
        }),
        xmp_state: None,
    }
}

fn templated(v: &Value, dir: &str) -> Value {
    match v {
        Value::String(s) => Value::String(s.replace(dir, "{dir}")),
        Value::Array(a) => Value::Array(a.iter().map(|x| templated(x, dir)).collect()),
        Value::Object(o) => Value::Object(
            o.iter()
                .map(|(k, x)| (k.clone(), templated(x, dir)))
                .collect::<Map<_, _>>(),
        ),
        other => other.clone(),
    }
}

fn fields(m: &XmpMedia, dir: &str) -> Value {
    templated(
        &json!({
            "rating": m.rating, "is_favorite": m.is_favorite, "label": m.label,
            "title": m.title, "description": m.description, "tags": m.tags,
            "exif": m.exif.as_ref().map(|e| json!({
                "lat": e.lat, "lon": e.lon, "city": e.city, "country": e.country,
                "location_set_manually": e.location_set_manually, "extracted": e.extracted,
            })),
            "xmp_state": m.xmp_state,
        }),
        dir,
    )
}

fn write_doc(path: &Path, doc: &Value, step: u64, base: u64) {
    match doc.as_str() {
        None => {
            let _ = std::fs::remove_file(path);
        }
        Some(text) => {
            std::fs::write(path, text).unwrap();
            set_mtime(path, base + step * 1_000_000_000);
        }
    }
}

// Documented differences from Python (OPEN-WORK MEDIA-3/MEDIA-4, F100):
// comments and processing instructions inside the document and the packet
// around it are kept, `Iptc4xmpCore:Location` is no longer filled from the
// city, empty keyword/person bags are not added, and a deleted sidecar
// releases ownership of what it imported. `canonical` removes exactly these
// differences; everything else is still compared byte for byte.

const IPTC_CORE: &str = "http://iptc.org/std/Iptc4xmpCore/1.0/xmlns/";
const EMPTY_WHEN_UNSET: [(&str, &str); 3] = [
    ("http://purl.org/dc/elements/1.1/", "subject"),
    ("http://ns.adobe.com/lightroom/1.0/", "hierarchicalSubject"),
    (
        "http://iptc.org/std/Iptc4xmpExt/2008-02-29/",
        "PersonInImage",
    ),
];

fn is(e: &Element, ns: &str, local: &str) -> bool {
    e.tag.ns.as_deref() == Some(ns) && e.tag.local == local
}

/// Drops `#markup` nodes (comments, PIs), joining text like ElementTree.
fn strip_markup(e: &mut Element) {
    let mut kept: Vec<Element> = Vec::new();
    for mut child in std::mem::take(&mut e.children) {
        if child.tag.ns.is_none() && child.tag.local == "#markup" {
            if let Some(tail) = child.tail.take() {
                let slot = match kept.last_mut() {
                    Some(prev) => &mut prev.tail,
                    None => &mut e.text,
                };
                slot.get_or_insert_with(String::new).push_str(&tail);
            }
            continue;
        }
        strip_markup(&mut child);
        kept.push(child);
    }
    e.children = kept;
}

fn drop_exported(e: &mut Element, location: bool) {
    let rdf = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
    e.children.retain(|c| {
        let empty_bag = EMPTY_WHEN_UNSET.iter().any(|(ns, local)| is(c, ns, local))
            && matches!(c.children.as_slice(), [bag] if is(bag, rdf, "Bag") && bag.children.is_empty());
        !(empty_bag || (location && is(c, IPTC_CORE, "Location")))
    });
    for child in &mut e.children {
        drop_exported(child, location);
    }
}

/// The document without the documented differences, re-serialized.
fn canonical(doc: &str, drop_location: bool) -> String {
    let Ok(mut root) = parse(doc.as_bytes()) else {
        return doc.to_owned();
    };
    strip_markup(&mut root);
    drop_exported(&mut root, drop_location);
    String::from_utf8(serialize(&root)).unwrap()
}

/// The packet wrapper (anything before the root element) of `doc`.
fn wrapper(doc: &str) -> &str {
    let doc = doc.trim_start_matches('\u{feff}');
    doc.find("<?xpacket").filter(|&i| i == 0).map_or("", |_| {
        let end = doc.find("?>").map_or(0, |i| i + 2);
        &doc[..end]
    })
}

#[test]
#[ignore = "needs fixtures/out/xmp (dump_xmp_fixtures.py)"]
fn xmp_matches_python() {
    let Some(root) = fixtures_dir() else { return };
    let file = root.join("out").join("xmp").join("xmp.json");
    let data: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    let base = data["base_mtime_ns"].as_u64().unwrap();
    let mut failures: Vec<String> = Vec::new();
    let mut checked = 0usize;

    // ElementTree round trips.
    for case in data["roundtrip"].as_array().unwrap() {
        let doc = case["doc"].as_str().unwrap();
        let got = parse(doc.as_bytes()).ok().map(|mut r| {
            strip_markup(&mut r);
            String::from_utf8(serialize(&r)).unwrap()
        });
        let want = case["out"].as_str().map(str::to_owned);
        if got != want {
            failures.push(format!(
                "roundtrip {doc:?}:\n  got  {got:?}\n  want {want:?}"
            ));
        }
        checked += 1;
    }

    let scratch = tempfile::tempdir().unwrap();
    for case in data["read_tree"].as_array().unwrap() {
        let path = scratch.path().join("t.xmp");
        std::fs::write(&path, case["doc"].as_str().unwrap()).unwrap();
        let got = read_tree(&path).err().map(|e| error_kind(&e).to_owned());
        let want = case["error"].as_str().map(|s| py_kind(s).to_owned());
        if got != want {
            failures.push(format!(
                "read_tree {}: got {got:?}, want {want:?}",
                case["doc"]
            ));
        }
        checked += 1;
    }

    for case in data["values"].as_array().unwrap() {
        let doc = data["docs"][case["doc"].as_str().unwrap()]
            .as_str()
            .unwrap();
        let path = scratch.path().join("v.xmp");
        std::fs::write(&path, doc).unwrap();
        let tree = read_tree(&path).unwrap();
        let got = json!(values(&tree, case["name"].as_str().unwrap()));
        if got != case["values"] {
            failures.push(format!(
                "values {} {}: got {got}, want {}",
                case["doc"], case["name"], case["values"]
            ));
        }
        checked += 1;
    }

    for case in data["coordinate"].as_array().unwrap() {
        let text = case["text"].as_str().unwrap();
        let got = coordinate(text, case["latitude"].as_bool().unwrap()).ok();
        let want = case["value"].as_f64();
        if got.map(f64::to_bits) != want.map(f64::to_bits) {
            failures.push(format!("coordinate {text:?}: got {got:?}, want {want:?}"));
        }
        checked += 1;
    }

    // import_sidecar sequences.
    for case in data["import"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let dir_str = dir.path().to_string_lossy().into_owned();
        let original = dir.path().join("photo.nef");
        std::fs::write(&original, b"original file bytes").unwrap();
        let mut media = media_from(&case["media"], &original);
        for (i, step) in case["steps"].as_array().unwrap().iter().enumerate() {
            let deleted = step["doc"].is_null()
                && !step.get("same").and_then(Value::as_bool).unwrap_or(false);
            let owned = media
                .xmp_state
                .as_ref()
                .is_some_and(|state| state.contains_key("stamp"));
            if !step.get("same").and_then(Value::as_bool).unwrap_or(false) {
                let target = dir.path().join(step["file"].as_str().unwrap());
                write_doc(&target, &step["doc"], i as u64, base);
            }
            let (returned, error) = match import_sidecar(&mut media) {
                Ok(r) => (Some(r), None),
                Err(e) => (None, Some(error_kind(&e))),
            };
            let mut want_returned = step["returned"].as_bool();
            let mut want_media = step["media"].clone();
            if deleted && owned {
                // The values stay local; the sidecar no longer owns them.
                want_returned = Some(true);
                want_media["xmp_state"] = json!({"sidecar_removed": true});
            }
            let want_error = step["error"].as_str().map(py_kind);
            if returned != want_returned || error != want_error {
                failures.push(format!(
                    "import {name}[{i}]: got {returned:?}/{error:?}, want {want_returned:?}/{want_error:?}",
                ));
            }
            let got = fields(&media, &dir_str);
            if got != want_media {
                failures.push(format!(
                    "import {name}[{i}] media:\n  got  {got}\n  want {want_media}"
                ));
            }
            checked += 1;
            if deleted && owned {
                // Python lets a later sidecar retract values the deleted one
                // imported; here they stay local (covered by the xmp unit tests).
                break;
            }
        }
        assert_eq!(std::fs::read(&original).unwrap(), b"original file bytes");
    }

    // export_sidecar.
    for case in data["export"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("photo.nef");
        std::fs::write(&original, b"original file bytes").unwrap();
        let mut media = media_from(&case["media"], &original);
        let people: Vec<String> = case["people"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p.as_str().unwrap().to_owned())
            .collect();
        let existing = case
            .get("existing_file")
            .and_then(Value::as_str)
            .unwrap_or("photo.nef.xmp");
        if !case["existing"].is_null() {
            write_doc(&dir.path().join(existing), &case["existing"], 0, base);
        }
        let read_only = case
            .get("read_only")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let ensure = |_: &Path| -> Result<(), String> {
            if read_only {
                Err("read-only media folder".into())
            } else {
                Ok(())
            }
        };
        let mut error = None;
        let mut rewrites = Vec::new();
        let mut out = None;
        let mut path_name = None;
        for attempt in 0..2 {
            match export_sidecar(&mut media, &people, &ensure) {
                Ok(path) => {
                    path_name = Some(path.file_name().unwrap().to_string_lossy().into_owned());
                    rewrites.push(mtime(&path) != base);
                    if attempt == 0 {
                        out = Some(String::from_utf8(std::fs::read(&path).unwrap()).unwrap());
                        let mut keys: Vec<String> =
                            media.xmp_state.as_ref().unwrap().keys().cloned().collect();
                        keys.sort();
                        if json!(keys) != case["xmp_state_keys"] {
                            failures.push(format!("export {name}: state keys {keys:?}"));
                        }
                    }
                    set_mtime(&path, base);
                }
                Err(e) => {
                    error = Some(error_kind(&e));
                    break;
                }
            }
        }
        let want_error = case["error"].as_str().map(py_kind);
        if error != want_error {
            failures.push(format!(
                "export {name}: error {error:?}, want {want_error:?}"
            ));
        }
        if json!(rewrites) != case["rewrites"] {
            failures.push(format!(
                "export {name}: rewrites {rewrites:?}, want {}",
                case["rewrites"]
            ));
        }
        if json!(path_name) != case["path"] {
            failures.push(format!(
                "export {name}: path {path_name:?}, want {}",
                case["path"]
            ));
        }
        let existing_doc = case["existing"].as_str().unwrap_or("");
        let drop_location = !existing_doc.contains("Iptc4xmpCore:Location");
        let want_out = case.get("out").and_then(Value::as_str);
        if out.as_deref().map(|o| canonical(o, drop_location))
            != want_out.map(|o| canonical(o, drop_location))
        {
            failures.push(format!(
                "export {name}:\n  got  {out:?}\n  want {want_out:?}"
            ));
        }
        if let Some(out) = &out
            && wrapper(out) != wrapper(existing_doc)
        {
            failures.push(format!("export {name}: packet wrapper not kept"));
        }
        let mut files: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        files.sort();
        let want_files: Vec<String> = case["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f.as_str().unwrap().to_owned())
            .filter(|f| f != ".omoide" && f != "database")
            .collect();
        if files != want_files {
            failures.push(format!(
                "export {name}: files {files:?}, want {want_files:?}"
            ));
        }
        if let Some(after) = case.get("existing_after").and_then(Value::as_str) {
            let got = std::fs::read_to_string(dir.path().join(existing)).unwrap();
            if canonical(&got, drop_location) != canonical(after, drop_location) {
                failures.push(format!("export {name}: existing sidecar changed"));
            }
        }
        assert_eq!(std::fs::read(&original).unwrap(), b"original file bytes");
        checked += 1;
    }

    // update_exif_gps on a RAW path.
    for case in data["gps_sidecar"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("photo.nef");
        std::fs::write(&original, b"original file bytes").unwrap();
        if !case["existing"].is_null() {
            write_doc(
                &dir.path().join("photo.nef.xmp"),
                &case["existing"],
                0,
                base,
            );
        }
        let ok = |_: &Path| Ok(());
        let path = write_gps_sidecar(
            &original,
            case["lat"].as_f64().unwrap(),
            case["lon"].as_f64().unwrap(),
            &ok,
        )
        .unwrap();
        let got = std::fs::read_to_string(path).unwrap();
        let existing_doc = case["existing"].as_str().unwrap_or("");
        if canonical(&got, false) != canonical(case["out"].as_str().unwrap(), false)
            || wrapper(&got) != wrapper(existing_doc)
        {
            failures.push(format!(
                "gps {name}:\n  got  {got:?}\n  want {}",
                case["out"]
            ));
        }
        assert_eq!(std::fs::read(&original).unwrap(), b"original file bytes");
        checked += 1;
    }

    // link_derivatives.
    for case in data["link"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let native = dir.path().to_string_lossy().into_owned();
        let posix = native.replace('\\', "/");
        let items: Vec<DerivativeMedia> = case["media"]
            .as_array()
            .unwrap()
            .iter()
            .zip(case["ids"].as_array().unwrap())
            .map(|(m, id)| DerivativeMedia {
                id: id.as_i64().unwrap(),
                path: dir
                    .path()
                    .join(m["name"].as_str().unwrap())
                    .to_string_lossy()
                    .into_owned(),
                is_video: m.get("duration").is_some_and(|d| !d.is_null()),
                xmp_state: m.get("xmp_state").and_then(Value::as_object).map(|s| {
                    s.iter()
                        .map(|(k, v)| {
                            let v = v.as_str().unwrap();
                            let d = if v.starts_with("file:") {
                                &posix
                            } else {
                                &native
                            };
                            (k.clone(), json!(v.replace("{dir}", d)))
                        })
                        .collect()
                }),
                derived_from_id: m.get("derived_from_id").and_then(Value::as_i64),
            })
            .collect();
        let links = link_derivatives(&items);
        let got: Vec<Option<i64>> = items
            .iter()
            .map(|m| {
                links
                    .iter()
                    .find(|l| l.media_id == m.id)
                    .map_or(m.derived_from_id, |l| l.derived_from_id)
            })
            .collect();
        if json!(got) != case["derived"] {
            failures.push(format!(
                "link {name}: got {got:?}, want {}",
                case["derived"]
            ));
        }
        checked += 1;
    }

    println!("{checked} XMP cases, {} differences", failures.len());
    for f in &failures {
        println!("{f}");
    }
    assert!(failures.is_empty());
}
