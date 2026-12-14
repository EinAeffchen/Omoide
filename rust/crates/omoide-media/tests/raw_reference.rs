//! VERIFY-2: RAW files against Python's reading of them
//! (`scripts/rust_port/dump_raw_reference.py`, path in `OMOIDE_RAW_REFERENCE`;
//! skipped without it). For every file LibRaw returns a JPEG preview for, the
//! preview the port opens must have the same size and display with the same
//! orientation. For the container formats (CR3, RAF, RW2, F359) RAF and RW2
//! previews must be LibRaw's bytes (CR3's gain LibRaw's EXIF block, so only
//! the JPEG track is compared by size), with Pillow's taken date and, for RAF
//! and RW2, its Make and Model.

use std::path::Path;

use omoide_media::decode::{container_preview_jpeg, embedded_jpeg, open_image};
use omoide_media::exif::read_image_exif;
use serde_json::Value;
use sha2::{Digest, Sha256};

#[test]
fn raw_files_open_like_python() {
    let Some(reference) = std::env::var_os("OMOIDE_RAW_REFERENCE") else {
        eprintln!("SKIP: OMOIDE_RAW_REFERENCE not set");
        return;
    };
    let entries: Vec<Value> =
        serde_json::from_str(&std::fs::read_to_string(reference).unwrap()).unwrap();
    let mut failures = Vec::new();
    let mut checked = 0;
    for entry in &entries {
        let path = Path::new(entry["file"].as_str().unwrap());
        let Some(sha) = entry["sha256"].as_str() else {
            // No JPEG preview in LibRaw either: Python failed or used a bitmap.
            continue;
        };
        // Known difference (F359): for the Coolpix E5700 (2002) LibRaw builds
        // a 640x480 JPEG that is not stored in the file; the port shows
        // rawler's 160x120 thumbnail.
        if entry["model"].as_str() == Some("E5700") {
            continue;
        }
        checked += 1;
        let name = path.file_name().unwrap().to_string_lossy();
        let data = std::fs::read(path).unwrap();
        let cr3 = data.get(4..12) == Some(b"ftypcrx ");
        if embedded_jpeg(&data).is_none() && !cr3 {
            match container_preview_jpeg(&data) {
                Some(range) => {
                    let got = hex(&Sha256::digest(&data[range]));
                    if got != sha {
                        failures.push(format!("{name}: preview bytes differ from LibRaw"));
                    }
                }
                None => failures.push(format!("{name}: no container preview found")),
            }
        }
        let opened = match open_image(path) {
            Ok(opened) => opened,
            Err(e) => {
                failures.push(format!("{name}: {e}"));
                continue;
            }
        };
        let want_size = (
            entry["size"][0].as_u64().unwrap() as u32,
            entry["size"][1].as_u64().unwrap() as u32,
        );
        if opened.size() != want_size {
            failures.push(format!("{name}: size {:?} vs {want_size:?}", opened.size()));
        }
        // Python displayed the preview JPEG with its own EXIF orientation.
        // TIFF-based RAW applies LibRaw's flip instead (byte-identical
        // previews, P3-5), so only a quarter-turn disagreement counts.
        let quarter = |o: u64| (5..=8).contains(&o);
        let want_quarter = quarter(entry["orientation"].as_u64().unwrap_or(1));
        if quarter(u64::from(opened.orientation())) != want_quarter {
            failures.push(format!(
                "{name}: orientation {} vs Python {}",
                opened.orientation(),
                entry["orientation"]
            ));
        }
        // TIFF-based RAW reads the container's EXIF on purpose (F99), so
        // Python's LibRaw-normalized names only bind the container formats.
        if embedded_jpeg(&data).is_some() {
            continue;
        }
        let record = read_image_exif(&data).and_then(|e| e.record());
        let exif = read_image_exif(&data);
        let got = (
            record.as_ref().and_then(|r| r.make.clone()),
            record.as_ref().and_then(|r| r.model.clone()),
            exif.and_then(|e| e.datetime_text()),
        );
        let mut want = (
            entry["make"].as_str().map(str::to_owned),
            entry["model"].as_str().map(str::to_owned),
            entry["taken"].as_str().map(str::to_owned),
        );
        if cr3 {
            // The camera's own names (CMT1, "Canon EOS R6"), as for CR2.
            want.0.clone_from(&got.0);
            want.1.clone_from(&got.1);
        }
        if got != want {
            failures.push(format!("{name}: EXIF {got:?} vs Python {want:?}"));
        }
    }
    println!("{checked} RAW files with a JPEG preview checked");
    assert!(
        checked > 0,
        "no RAW file with a JPEG preview in the reference"
    );
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
