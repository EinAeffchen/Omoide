//! §10.2 geocode row (P2-11): `rg.search(coords, mode=1)` results for the
//! dev profile's GPS coordinates plus a world grid and landmarks
//! (`fixtures/out/geocode/geocode.json`, `query` = input). Expected 100 %
//! agreement on name, admin1/2, country code and matched coordinates.
//!
//! `cargo test -p parity --test geocode -- --ignored`.

use omoide_ml::geocode::Geocoder;
use parity::fixtures_dir;
use serde::Deserialize;

#[derive(Deserialize)]
struct Row {
    query: [f64; 2],
    lat: String,
    lon: String,
    name: String,
    admin1: String,
    admin2: String,
    cc: String,
}

#[test]
#[ignore = "reads the geocode fixture; run with --ignored"]
fn geocode_matches_python() {
    let Some(root) = fixtures_dir() else { return };
    let rows: Vec<Row> = serde_json::from_str(
        &std::fs::read_to_string(root.join("out/geocode/geocode.json")).unwrap(),
    )
    .unwrap();
    let g = Geocoder::shared().unwrap();
    let started = std::time::Instant::now();
    let coords: Vec<(f64, f64)> = rows.iter().map(|r| (r.query[0], r.query[1])).collect();
    let got = g.search_many(&coords);
    let elapsed = started.elapsed();
    let mismatches: Vec<String> = rows
        .iter()
        .zip(&got)
        .filter(|(w, p)| {
            (
                w.lat.as_str(),
                w.lon.as_str(),
                w.name.as_str(),
                w.admin1.as_str(),
                w.admin2.as_str(),
                w.cc.as_str(),
            ) != (
                p.lat.as_str(),
                p.lon.as_str(),
                p.name.as_str(),
                p.admin1.as_str(),
                p.admin2.as_str(),
                p.cc.as_str(),
            )
        })
        .map(|(w, p)| format!("{:?}: {} vs {}", w.query, p.name, w.name))
        .collect();
    println!(
        "geocode: {} coordinates, {} mismatches {mismatches:?}, {:.1} ms",
        rows.len(),
        mismatches.len(),
        elapsed.as_secs_f64() * 1e3
    );
    assert!(mismatches.is_empty());
}
