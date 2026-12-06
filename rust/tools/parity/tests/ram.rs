//! §10.2 RAM++ rows (P2-5): scores of all 4585 tags on the reference frames
//! (`fixtures/out/ram/`, CPU execution provider), the thresholded tag sets,
//! the model signature, and the managed cache: the marker written by the
//! Python app must validate here without re-downloading or re-hashing.
//!
//! `cargo test -p parity --test ram -- --ignored`.

use ndarray::Array2;
use ndarray_npy::read_npy;
use omoide_ml::ram::{self, RamTagger};
use parity::{fixtures_dir, models_dir};
use serde::Deserialize;

#[derive(Deserialize)]
struct Meta {
    signature: String,
    image_ids: Vec<String>,
    n_tags: usize,
    label_input_rank: usize,
}

#[test]
#[ignore = "loads RAM++ (~0.9 GB); run with --ignored"]
fn ram_matches_python() {
    let Some(root) = fixtures_dir() else { return };
    let dir = root.join("out/ram");
    let meta: Meta =
        serde_json::from_str(&std::fs::read_to_string(dir.join("meta.json")).unwrap()).unwrap();
    let want: Array2<f32> = read_npy(dir.join("scores.npy")).unwrap();

    // The Python-written marker validates by size + mtime_ns alone.
    let status = ram::ram_model_status(&models_dir(), None);
    assert_eq!(status["status"], "ready", "{status:?}");
    let started = std::time::Instant::now();
    let path = ram::resolve_ram_model_path(None, &models_dir()).expect("cached model");
    assert!(
        started.elapsed().as_secs_f64() < 5.0,
        "the cached files were re-hashed"
    );

    let started = std::time::Instant::now();
    let mut tagger = RamTagger::new(&path, false).expect("load RAM++");
    assert_eq!(tagger.signature, meta.signature);
    assert_eq!(tagger.tags.len(), meta.n_tags);
    assert_eq!(tagger.label_input_rank, meta.label_input_rank);
    let labels: Vec<String> = tagger.tags.clone();
    let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
    let (mut max_diff, mut sum_diff, mut n) = (0f32, 0f64, 0usize);
    let mut set_mismatch = Vec::new();
    let mut per_image: Vec<(f32, String, String)> = Vec::new();
    for (row, id) in meta.image_ids.iter().enumerate() {
        let img = image::open(root.join("out/frames").join(format!("{id}.png")))
            .unwrap()
            .to_rgb8();
        let got = tagger.predict(&img, &labels).expect("predict");
        assert_eq!(got.len(), meta.n_tags);
        let mut differs = false;
        let mut worst = (0f32, String::new());
        for (i, (tag, score)) in got.iter().enumerate() {
            assert_eq!(tag, &tagger.tags[i]);
            let w = want[[row, i]];
            let d = (score - w).abs();
            max_diff = max_diff.max(d);
            if d > worst.0 {
                worst = (d, tag.clone());
            }
            sum_diff += f64::from(d);
            n += 1;
            let t = tagger.thresholds[i];
            differs |= (*score >= t) != (w >= t);
        }
        if differs {
            set_mismatch.push(id.clone());
        }
        per_image.push((worst.0, id.clone(), worst.1));
    }
    println!(
        "RAM++: {} images x {} tags, max abs diff {max_diff:.2e}, mean {:.2e}, thresholded set mismatches {set_mismatch:?}, {:.1}s",
        meta.image_ids.len(),
        meta.n_tags,
        sum_diff / n as f64,
        started.elapsed().as_secs_f64()
    );
    per_image.sort_by(|a, b| b.0.total_cmp(&a.0));
    println!("worst images: {:?}", &per_image[..per_image.len().min(8)]);
    assert!(max_diff <= 0.01, "score diff {max_diff}");
    assert!(
        set_mismatch.len() <= meta.image_ids.len() / 100,
        "{set_mismatch:?}"
    );
}
