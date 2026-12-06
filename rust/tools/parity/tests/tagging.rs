//! §10.2 tag-prediction rows (P2-6): the tag matrix, thresholds and the
//! CLIP and hybrid (RAM++) predictions of `TagDetector` for the reference
//! media (`fixtures/out/tagging/`), plus `make_tag_views` sizes. The dev
//! profile uses default tagging settings (center views), where Python scores
//! the media's stored search embedding (`stored_embeddings.npy`) instead of
//! encoding the frame again; RAM++ still sees the frame.
//!
//! `cargo test -p parity --test tagging -- --ignored`.

use std::collections::{BTreeMap, HashMap};

use ndarray::Array2;
use ndarray_npy::read_npy;
use omoide_config::{PhotoViews, TaggingBackend, TaggingSettings};
use omoide_ml::clip::{ClipEncoder, ensure_model_files};
use omoide_ml::ram::{RamTagger, resolve_ram_model_path};
use omoide_ml::tagging::{self, TagDetector, TagPrediction};
use parity::{cosine, fixtures_dir, models_dir};
use serde::Deserialize;

const CLIP_REPO: &str = "immich-app/XLM-Roberta-Base-ViT-B-32__laion5b_s13b_b90k";
const CLIP_MODEL: &str = "xlm-roberta-base-ViT-B-32";

#[derive(Deserialize)]
struct Fixture {
    tags: Vec<String>,
    backends: BTreeMap<String, Backend>,
    view_sizes: BTreeMap<String, BTreeMap<String, Vec<[u32; 2]>>>,
}

#[derive(Deserialize)]
struct Backend {
    signature: String,
    thresholds: BTreeMap<String, f64>,
    predictions: BTreeMap<String, BTreeMap<String, Pred>>,
}

#[derive(Deserialize)]
struct Stored {
    ids: Vec<String>,
}

#[derive(Deserialize)]
struct Pred {
    score: f64,
    threshold: f64,
    source: String,
    matched: bool,
}

fn frame(root: &std::path::Path, id: &str) -> image::RgbImage {
    image::open(root.join("out/frames").join(format!("{id}.png")))
        .unwrap()
        .to_rgb8()
}

fn compare(
    name: &str,
    want: &BTreeMap<String, BTreeMap<String, Pred>>,
    got: &HashMap<String, indexmap::IndexMap<String, TagPrediction>>,
) -> Vec<String> {
    let (mut max_score, mut max_thr, mut flips, mut source) = (0f64, 0f64, Vec::new(), 0usize);
    let mut media_flips = 0usize;
    for (id, preds) in want {
        let g = &got[id];
        let mut flipped = false;
        for (tag, w) in preds {
            let p = &g[tag];
            max_score = max_score.max((p.score - w.score).abs());
            max_thr = max_thr.max((p.threshold - w.threshold).abs());
            source += usize::from(p.source != w.source);
            if p.matched() != w.matched {
                flips.push(format!(
                    "{id}/{tag} ({:.4} vs {:.4}, thr {:.4})",
                    p.score, w.score, w.threshold
                ));
                flipped = true;
            }
        }
        media_flips += usize::from(flipped);
    }
    println!(
        "{name}: {} media, max score diff {max_score:.2e}, max threshold diff {max_thr:.2e}, source mismatches {source}, \
         media with a different tag set {media_flips} ({flips:?})",
        want.len()
    );
    let mut errors = Vec::new();
    if media_flips * 100 > want.len() {
        errors.push(format!(
            "{name}: matched tag sets differ on more than 1% of media"
        ));
    }
    if source > 0 || max_thr > 1e-6 {
        errors.push(format!("{name}: thresholds or sources differ"));
    }
    errors
}

#[test]
#[ignore = "loads CLIP and RAM++; run with --ignored"]
fn tagging_matches_python() {
    let Some(root) = fixtures_dir() else { return };
    let dir = root.join("out/tagging");
    let fx: Fixture =
        serde_json::from_str(&std::fs::read_to_string(dir.join("tagging.json")).unwrap()).unwrap();
    let mut errors = Vec::new();

    // View sizes (pure image code).
    let mut view_mismatch = 0;
    for (mode_name, mode) in [
        ("center", PhotoViews::Center),
        ("full", PhotoViews::Full),
        ("multi", PhotoViews::Multi),
    ] {
        for (id, sizes) in &fx.view_sizes[mode_name] {
            let got: Vec<[u32; 2]> = tagging::make_tag_views(&frame(&root, id), mode)
                .iter()
                .map(|v| [v.width(), v.height()])
                .collect();
            if &got != sizes {
                view_mismatch += 1;
            }
        }
    }
    println!("view sizes: {view_mismatch} mismatches");
    if view_mismatch > 0 {
        errors.push("make_tag_views sizes differ".into());
    }

    let stored: Stored =
        serde_json::from_str(&std::fs::read_to_string(dir.join("stored_embeddings.json")).unwrap())
            .unwrap();
    let stored_rows: Array2<f32> = read_npy(dir.join("stored_embeddings.npy")).unwrap();
    let stored: HashMap<&str, usize> = stored
        .ids
        .iter()
        .enumerate()
        .map(|(i, id)| (id.as_str(), i))
        .collect();

    let encoder = ClipEncoder::new(
        &ensure_model_files(CLIP_REPO, &models_dir()).unwrap(),
        false,
    )
    .unwrap();
    let sanitized = tagging::sanitize_custom_tag_list(tagging::DEFAULT_TAGS);
    assert_eq!(sanitized, fx.tags, "default vocabulary");

    for backend_name in ["clip", "hybrid"] {
        let want = &fx.backends[backend_name];
        let settings = TaggingSettings {
            backend: if backend_name == "hybrid" {
                TaggingBackend::Hybrid
            } else {
                TaggingBackend::Clip
            },
            ..TaggingSettings::default()
        };
        let mut detector = TagDetector::new(&fx.tags, &settings, CLIP_MODEL, &encoder, || {
            RamTagger::new(&resolve_ram_model_path(None, &models_dir())?, false)
        })
        .unwrap();
        assert_eq!(detector.signature, want.signature);
        // Python learned from the dev DB's feedback (if any); report the
        // cutoffs that differ from the feedback-free ones, then use Python's.
        let learned: Vec<_> = fx
            .tags
            .iter()
            .enumerate()
            .filter(|(i, t)| {
                (f64::from(detector.thresholds[*i]) - want.thresholds[*t]).abs() > 1e-6
            })
            .map(|(_, t)| t.clone())
            .collect();
        println!(
            "{backend_name}: CLIP thresholds differing from the feedback-free ones: {learned:?}"
        );
        for (i, t) in fx.tags.iter().enumerate() {
            detector.thresholds[i] = want.thresholds[t] as f32;
        }
        if backend_name == "clip" {
            let matrix: Array2<f32> = read_npy(dir.join("tag_matrix.npy")).unwrap();
            let min_cos = (0..matrix.nrows())
                .map(|r| {
                    cosine(
                        matrix.row(r).as_slice().unwrap(),
                        &detector.matrix.row(r).to_vec(),
                    )
                })
                .fold(1.0f64, f64::min);
            println!(
                "tag matrix: {} tags, min row cosine {min_cos:.7}",
                matrix.nrows()
            );
            if min_cos < 0.9999 {
                errors.push("tag matrix differs".into());
            }
        }
        let union = detector.ram_label_union();
        let union_refs: Vec<&str> = union.iter().map(String::as_str).collect();
        let mut got = HashMap::new();
        for id in want.predictions.keys() {
            let img = frame(&root, id);
            let row = stored[id.as_str()];
            let vectors = stored_rows.slice(ndarray::s![row..=row, ..]);
            let mut preds = detector.predict_vectors(vectors);
            if let Some(ram) = detector.ram.as_mut() {
                let cached: HashMap<String, f64> = ram
                    .predict(&img, &union_refs)
                    .unwrap()
                    .into_iter()
                    .map(|(k, v)| (k, f64::from(v)))
                    .collect();
                detector.apply_ram(&mut preds, &cached);
            }
            got.insert(id.clone(), preds);
        }
        errors.extend(compare(backend_name, &want.predictions, &got));
    }
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}
