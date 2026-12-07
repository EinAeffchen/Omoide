//! §10.2 phash rows (P2-7), images: bit-identical `imagehash.phash` (C5).
//!
//! Two checks per fixture image:
//! 1. the hash math on Pillow's own `convert("L")` output
//!    (`out/phash/gray/`, from `scripts/rust_port/dump_phash_gray.py`) must
//!    give the stored hash exactly;
//! 2. end to end from the original file, opened like `app/raw.py::open_image`
//!    by `omoide_media::decode` (no draft, no transpose): every hash must
//!    match exactly. HEIF needs `OMOIDE_LIBHEIF_PATH` (see `tests/decode.rs`).
//!
//! Video hashes: P3-4 (`tests/scenes.rs`).
//!
//! `cargo test -p parity --release --test phash -- --ignored`.

use std::collections::BTreeMap;

use omoide_ml::phash;
use parity::{MediaKind, fixtures_dir, load_manifest};

#[test]
#[ignore = "reads the fixture media; run with --ignored"]
fn phash_matches_python() {
    let Some(root) = fixtures_dir() else { return };
    let want: BTreeMap<String, String> =
        serde_json::from_str(&std::fs::read_to_string(root.join("out/phash/phash.json")).unwrap())
            .unwrap();
    let gray_dir = root.join("out/phash/gray");
    let modes: BTreeMap<String, (String, String)> =
        serde_json::from_str(&std::fs::read_to_string(gray_dir.join("gray.json")).unwrap())
            .unwrap();

    let mut math_mismatch = Vec::new();
    let mut plane_diff: Vec<(String, String, usize, i32)> = Vec::new();
    let mut e2e_mismatch = Vec::new();
    let mut skipped = Vec::new();
    let mut checked = 0;
    for item in load_manifest(&root).unwrap() {
        if item.kind != MediaKind::Image {
            continue;
        }
        let expected = &want[&item.id];
        let gray = image::open(gray_dir.join(format!("{}.png", item.id)))
            .unwrap()
            .to_luma8();
        let got = phash::to_hex(phash::phash_gray(&gray));
        if &got != expected {
            math_mismatch.push(format!("{} {got} vs {expected}", item.id));
        }
        checked += 1;

        let Ok(img) = omoide_media::decode::open_image(&item.path).and_then(|o| o.decode()) else {
            skipped.push(item.id.clone());
            continue;
        };
        let mine = phash::pillow_convert_l(&img);
        let mode = &modes[&item.id].0;
        let is_jpeg = item
            .path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("jpg"));
        if mine.dimensions() != gray.dimensions() {
            plane_diff.push((item.id.clone(), mode.clone(), usize::MAX, 0));
        } else {
            let diffs: Vec<i32> = mine
                .as_raw()
                .iter()
                .zip(gray.as_raw())
                .map(|(a, b)| (i32::from(*a) - i32::from(*b)).abs())
                .filter(|d| *d > 0)
                .collect();
            if !diffs.is_empty() {
                plane_diff.push((
                    item.id.clone(),
                    mode.clone(),
                    diffs.len(),
                    *diffs.iter().max().unwrap(),
                ));
            }
        }
        let e2e = phash::phash_image(&img);
        if &e2e != expected {
            let d = phash::hamming(
                phash::from_hex(&e2e).unwrap(),
                phash::from_hex(expected).unwrap(),
            );
            e2e_mismatch.push((item.id.clone(), is_jpeg, d));
        }
    }
    println!("hash math on Pillow's L: {checked} images, mismatches {math_mismatch:?}");
    println!(
        "end to end (omoide_media::decode): skipped {skipped:?}; luma planes differing {} (id, mode, pixels, max): {:?}",
        plane_diff.len(),
        &plane_diff[..plane_diff.len().min(10)]
    );
    println!(
        "end-to-end hash mismatches (id, jpeg, hamming): {} {e2e_mismatch:?}",
        e2e_mismatch.len()
    );
    assert!(math_mismatch.is_empty(), "phash math differs");
    assert!(skipped.is_empty(), "undecodable: {skipped:?}");
    assert!(e2e_mismatch.is_empty(), "end-to-end hashes differ");
}
