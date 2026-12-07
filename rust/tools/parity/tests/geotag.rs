//! P3-5b: geotag writes into files against Python (`out/geotag/` from
//! `dump_geotag_fixtures.py`).
//!
//! Per case (input × coordinates), on a fresh copy:
//! - JPEG/WebP/PNG: the GPS tags read back equal Python's write (refs and
//!   rationals); every non-GPS EXIF field of the original is still there
//!   with the same value (Rust edits losslessly, F103); JPEG scan data is
//!   byte-identical to the original, WebP/PNG pixels equal Python's output;
//! - other formats: the original is untouched and the sidecar equals
//!   Python's RAW branch applied to that file (the F103 `fixed` reference).
//!
//! Plus `_write_block_reason` messages for writable, read-only, missing,
//! read-only-sidecar and read-only-media-dir cases.
//!
//! `cargo test -p parity --release --test geotag -- --ignored --nocapture`.

use std::path::Path;

use exif::{Context, In, Tag};
use omoide_media::exif::read_image_exif;
use omoide_media::geotag::{GpsTarget, update_exif_gps, write_block_reason};
use parity::fixtures_dir;
use serde_json::{Value, json};

fn ok(_: &Path) -> Result<(), String> {
    Ok(())
}

fn gps_json(data: &[u8]) -> Value {
    let Some(exif) = read_image_exif(data) else {
        return Value::Null;
    };
    let e = exif.inner();
    let text = |tag| {
        e.get_field(tag, In::PRIMARY).and_then(|f| match &f.value {
            exif::Value::Ascii(v) => v.first().map(|s| String::from_utf8_lossy(s).into_owned()),
            _ => None,
        })
    };
    let rationals = |tag| {
        e.get_field(tag, In::PRIMARY).and_then(|f| match &f.value {
            exif::Value::Rational(v) => Some(
                v.iter()
                    .map(|r| json!([r.num, r.denom]))
                    .collect::<Vec<_>>(),
            ),
            _ => None,
        })
    };
    json!({
        "lat_ref": text(Tag::GPSLatitudeRef), "lat": rationals(Tag::GPSLatitude),
        "lon_ref": text(Tag::GPSLongitudeRef), "lon": rationals(Tag::GPSLongitude),
    })
}

/// Non-GPS fields as (ifd, tag, value) strings.
fn fields(data: &[u8]) -> Vec<String> {
    let Some(exif) = read_image_exif(data) else {
        return Vec::new();
    };
    let mut out: Vec<String> = exif
        .inner()
        .fields()
        .filter(|f| f.tag.0 != Context::Gps && f.tag != Tag::GPSInfoIFDPointer)
        .map(|f| format!("{:?}/{}: {}", f.ifd_num, f.tag, f.display_value()))
        .collect();
    out.sort();
    out
}

/// JPEG bytes from the first SOS marker on.
fn scan_data(data: &[u8]) -> &[u8] {
    let mut i = 2;
    while i + 4 <= data.len() {
        if data[i..i + 2] == [0xFF, 0xDA] {
            return &data[i..];
        }
        i += 2 + usize::from(u16::from_be_bytes([data[i + 2], data[i + 3]]));
    }
    &[]
}

#[test]
#[ignore = "needs fixtures/out/geotag (dump_geotag_fixtures.py)"]
fn geotag_writes_match_python() {
    let Some(root) = fixtures_dir() else { return };
    let base = root.join("out/geotag");
    let Ok(text) = std::fs::read_to_string(base.join("geotag.json")) else {
        eprintln!("SKIP: out/geotag/geotag.json missing");
        return;
    };
    let want: Value = serde_json::from_str(&text).unwrap();
    let work = tempfile::tempdir().unwrap();
    let mut failures = Vec::new();
    let mut preserved = 0usize;
    for case in want["cases"].as_array().unwrap() {
        let name = case["case"].as_str().unwrap();
        let input = base.join("inputs").join(case["input"].as_str().unwrap());
        let ext = input.extension().unwrap().to_string_lossy().into_owned();
        let copy = work.path().join(format!("{name}.{ext}"));
        std::fs::copy(&input, &copy).unwrap();
        let original = std::fs::read(&input).unwrap();
        let (lat, lon) = (case["lat"].as_f64().unwrap(), case["lon"].as_f64().unwrap());
        let target = update_exif_gps(&copy, lon, lat, &ok).unwrap();
        let after = std::fs::read(&copy).unwrap();
        if case["target"] == "sidecar" {
            if target != GpsTarget::Sidecar {
                failures.push(format!("{name}: target {target:?}"));
            }
            if after != original {
                failures.push(format!("{name}: original changed"));
            }
            let sidecar = std::fs::read_to_string(format!("{}.xmp", copy.display())).unwrap();
            if sidecar != case["sidecar"].as_str().unwrap() {
                failures.push(format!(
                    "{name}: sidecar\n  got  {sidecar}\n  want {}",
                    case["sidecar"]
                ));
            }
            continue;
        }
        let got = gps_json(&after);
        if got != case["gps"] {
            failures.push(format!("{name}: gps {got} vs {}", case["gps"]));
        }
        let before_fields = fields(&original);
        let after_fields = fields(&after);
        let lost: Vec<&String> = before_fields
            .iter()
            .filter(|f| !after_fields.contains(f))
            .collect();
        if !lost.is_empty() {
            failures.push(format!("{name}: lost {lost:?}"));
        }
        preserved += before_fields.len();
        let python = std::fs::read(base.join("python").join(format!("{name}.{ext}"))).unwrap();
        match target {
            GpsTarget::Jpeg => {
                if scan_data(&after) != scan_data(&original)
                    || scan_data(&python) != scan_data(&after)
                {
                    failures.push(format!("{name}: JPEG scan data differs"));
                }
            }
            GpsTarget::Png | GpsTarget::WebP => {
                let mine = image::load_from_memory(&after).unwrap().to_rgba8();
                let theirs = image::load_from_memory(&python).unwrap().to_rgba8();
                if mine != theirs {
                    failures.push(format!("{name}: pixels differ from Python's output"));
                }
            }
            GpsTarget::Sidecar => failures.push(format!("{name}: went to the sidecar")),
        }
    }

    // _write_block_reason
    let dir = work.path().join("reasons");
    std::fs::create_dir(&dir).unwrap();
    let first = base
        .join("inputs")
        .join(want["cases"][0]["input"].as_str().unwrap());
    let dir_str = dir.to_string_lossy().into_owned();
    let dir_repr = dir_str.replace('\\', "\\\\");
    for case in want["block_reasons"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let file = dir.join(case["file"].as_str().unwrap());
        if name != "missing" && !file.exists() {
            std::fs::copy(&first, &file).unwrap();
        }
        let set_readonly = |p: &Path, on: bool| {
            let mut perms = std::fs::metadata(p).unwrap().permissions();
            perms.set_readonly(on);
            std::fs::set_permissions(p, perms).unwrap();
        };
        if name == "read_only_attribute" {
            set_readonly(&file, true);
        }
        let sidecar = dir.join("ok.jpg.xmp");
        if case.get("readonly_sidecar").is_some() {
            std::fs::write(&sidecar, "<x/>").unwrap();
            set_readonly(&sidecar, true);
        }
        let refuse = |_: &Path| Err(format!("Media directory '{dir_str}' is read-only."));
        let check: &dyn Fn(&Path) -> Result<(), String> =
            if case.get("media_dir_read_only").is_some() {
                &refuse
            } else {
                &ok
            };
        let reason =
            write_block_reason(&file, case["sidecars"].as_bool().unwrap(), check).map(|r| {
                r.replace(&dir_repr, "{dir_repr}")
                    .replace(&dir_str, "{dir}")
            });
        if json!(reason) != case["reason"] {
            failures.push(format!(
                "block reason {name}: {reason:?} vs {}",
                case["reason"]
            ));
        }
        if name == "read_only_attribute" {
            set_readonly(&file, false);
        }
        if case.get("readonly_sidecar").is_some() {
            set_readonly(&sidecar, false);
        }
    }

    println!(
        "{} geotag cases ({preserved} original EXIF fields checked), {} block reasons, {} differences",
        want["cases"].as_array().unwrap().len(),
        want["block_reasons"].as_array().unwrap().len(),
        failures.len()
    );
    for f in &failures {
        println!("  {f}");
    }
    assert!(failures.is_empty());
}
