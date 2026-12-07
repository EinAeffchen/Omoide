//! RAW previews against LibRaw (`out/raw/raw.json` from
//! `dump_raw_fixtures.py`): `decode::embedded_jpeg` must pick the same
//! embedded JPEG as rawpy's `extract_thumb()` (same bytes), and `open_image`
//! must report the orientation LibRaw writes into it and the JPEG's size.
//!
//! `cargo test -p parity --release --test raw -- --ignored --nocapture`.

use omoide_media::decode::{embedded_jpeg, open_image};
use parity::fixtures_dir;
use serde_json::Value;
use sha2::{Digest, Sha256};

#[test]
#[ignore = "needs fixtures/out/raw (dump_raw_fixtures.py)"]
fn raw_previews_match_libraw() {
    let Some(root) = fixtures_dir() else { return };
    let Ok(text) = std::fs::read_to_string(root.join("out/raw/raw.json")) else {
        eprintln!("SKIP: out/raw/raw.json missing");
        return;
    };
    let want: Value = serde_json::from_str(&text).unwrap();
    let mut failures = Vec::new();
    for (id, row) in want.as_object().unwrap() {
        let path = std::path::Path::new(row["path"].as_str().unwrap());
        let data = std::fs::read(path).unwrap();
        let embedded = &row["embedded"];
        let got = embedded_jpeg(&data);
        match (&got, embedded.is_null()) {
            (Some(range), false) => {
                let sha: String = Sha256::digest(&data[range.clone()])
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect();
                if range.start as u64 != embedded["offset"].as_u64().unwrap()
                    || sha != embedded["sha256"].as_str().unwrap()
                {
                    failures.push(format!(
                        "{id}: picked {range:?}, LibRaw offset {} length {}",
                        embedded["offset"], embedded["length"]
                    ));
                }
            }
            (None, true) => {}
            _ => failures.push(format!("{id}: picked {got:?}, LibRaw {embedded}")),
        }
        let opened = open_image(path).unwrap();
        let thumb = &row["thumb"];
        if let Some(size) = thumb.get("size") {
            let (w, h) = opened.size();
            if serde_json::json!([w, h]) != *size {
                failures.push(format!("{id}: size {w}x{h}, LibRaw {size}"));
            }
            if u64::from(opened.orientation()) != thumb["orientation"].as_u64().unwrap() {
                failures.push(format!(
                    "{id}: orientation {}, LibRaw {}",
                    opened.orientation(),
                    thumb["orientation"]
                ));
            }
        }
        println!("{id}: {got:?} orientation {}", opened.orientation());
    }
    println!(
        "{} RAW files, {} differences",
        want.as_object().unwrap().len(),
        failures.len()
    );
    for f in &failures {
        println!("  {f}");
    }
    assert!(failures.is_empty());
}
