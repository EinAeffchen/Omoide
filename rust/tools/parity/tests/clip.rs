//! §10.2 CLIP rows (P2-1): text cleaning, token ids, preprocessing tensors,
//! image and text embeddings against the Python reference
//! (`fixtures/out/clip/<model>/`, computed on the CPU execution provider).
//!
//! `cargo test -p parity --test clip -- --ignored` (loads all four models;
//! ViT-H-14 needs ~5 GB RAM). Models come from the shared model cache
//! `<os config dir>/omoide/models` or `OMOIDE_TEST_MODELS_DIR`; models that
//! are not downloaded are skipped with a note.

use ndarray::{Array2, Array3, Array4, Axis};
use ndarray_npy::read_npy;
use omoide_ml::clip::{ClipEncoder, model_dir};
use parity::fixtures_dir;
use serde::Deserialize;
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
struct Meta {
    model: String,
    hf_repo: String,
    embedding_size: usize,
    image_ids: Vec<String>,
    preprocess_ids: Vec<String>,
    texts: Vec<String>,
    cleaned_texts: Vec<String>,
    token_ids: Vec<Vec<u32>>,
}

fn models_dir() -> PathBuf {
    std::env::var_os("OMOIDE_TEST_MODELS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let base = std::env::var_os("APPDATA")
                .map(PathBuf::from)
                .expect("APPDATA (set OMOIDE_TEST_MODELS_DIR elsewhere)");
            base.join("omoide").join("models")
        })
}

fn frame(root: &Path, id: &str) -> image::RgbImage {
    image::open(root.join("out/frames").join(format!("{id}.png")))
        .unwrap_or_else(|e| panic!("frame {id}: {e}"))
        .to_rgb8()
}

fn cosine(a: ndarray::ArrayView1<f32>, b: ndarray::ArrayView1<f32>) -> f64 {
    let dot: f64 = a
        .iter()
        .zip(b)
        .map(|(x, y)| f64::from(*x) * f64::from(*y))
        .sum();
    let n =
        |v: ndarray::ArrayView1<f32>| v.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>().sqrt();
    dot / (n(a) * n(b))
}

fn check_model(root: &Path, name: &str) -> Result<(), String> {
    let dir = root.join("out/clip").join(name);
    let meta: Meta =
        serde_json::from_str(&std::fs::read_to_string(dir.join("meta.json")).unwrap()).unwrap();
    let mdir = model_dir(&meta.hf_repo, &models_dir());
    if !mdir.join("visual/model.onnx").is_file() {
        eprintln!("SKIP {name}: not downloaded ({})", mdir.display());
        return Ok(());
    }
    let started = std::time::Instant::now();
    let enc = ClipEncoder::new(&mdir, false).map_err(|e| e.to_string())?;
    assert_eq!(enc.embedding_size, meta.embedding_size);
    let mut errors = Vec::new();

    // Text cleaning and tokens: identical.
    let texts: Vec<&str> = meta.texts.iter().map(String::as_str).collect();
    let cleaned = enc.clean_texts(&texts);
    let bad_clean = cleaned
        .iter()
        .zip(&meta.cleaned_texts)
        .filter(|(a, b)| a != b)
        .count();
    if bad_clean > 0 {
        let (a, b) = cleaned
            .iter()
            .zip(&meta.cleaned_texts)
            .find(|(a, b)| a != b)
            .unwrap();
        errors.push(format!(
            "{bad_clean} cleaned texts differ, e.g. {a:?} vs {b:?}"
        ));
    }
    let tokens = enc.tokenize(&texts).map_err(|e| e.to_string())?;
    let bad_tokens = tokens
        .iter()
        .zip(&meta.token_ids)
        .filter(|(a, b)| a != b)
        .count();
    if bad_tokens > 0 {
        let i = tokens
            .iter()
            .zip(&meta.token_ids)
            .position(|(a, b)| a != b)
            .unwrap();
        errors.push(format!(
            "{bad_tokens}/{} token rows differ, e.g. {:?}: {:?} vs {:?}",
            tokens.len(),
            meta.texts[i],
            &tokens[i][..12.min(tokens[i].len())],
            &meta.token_ids[i][..12.min(meta.token_ids[i].len())]
        ));
    }

    // Preprocessing: max abs <= 2/255, mean abs <= 0.002.
    let (mut max_abs, mut sum_abs, mut count) = (0f32, 0f64, 0usize);
    for id in &meta.preprocess_ids {
        let want: Array3<f32> = read_npy(dir.join("preprocess").join(format!("{id}.npy"))).unwrap();
        let got = enc.preprocess(&frame(root, id));
        assert_eq!(got.shape(), want.shape(), "{id}");
        for (a, b) in got.iter().zip(&want) {
            let d = (a - b).abs();
            max_abs = max_abs.max(d);
            sum_abs += f64::from(d);
            count += 1;
        }
    }
    let mean_abs = sum_abs / count as f64;
    if max_abs > 2.0 / 255.0 || mean_abs > 0.002 {
        errors.push(format!("preprocess max {max_abs} mean {mean_abs}"));
    }

    // Image embeddings: cosine >= 0.999 (batches of 16, like the generator).
    let want: Array2<f32> = read_npy(dir.join("image_embeddings.npy")).unwrap();
    let side = enc.image_size() as usize;
    let mut min_img = 1f64;
    for (chunk_i, chunk) in meta.image_ids.chunks(16).enumerate() {
        let mut batch = Array4::<f32>::zeros((chunk.len(), 3, side, side));
        for (i, id) in chunk.iter().enumerate() {
            batch
                .index_axis_mut(Axis(0), i)
                .assign(&enc.preprocess(&frame(root, id)));
        }
        let got = enc.encode_pixels(&batch).map_err(|e| e.to_string())?;
        for i in 0..chunk.len() {
            let c = cosine(got.row(i), want.row(chunk_i * 16 + i));
            min_img = min_img.min(c);
        }
    }
    if min_img < 0.999 {
        errors.push(format!("image embedding min cosine {min_img}"));
    }

    // Text embeddings: cosine >= 0.9999 (chunks of 64).
    let want: Array2<f32> = read_npy(dir.join("text_embeddings.npy")).unwrap();
    let mut min_txt = 1f64;
    for (chunk_i, chunk) in texts.chunks(64).enumerate() {
        let got = enc.encode_texts(chunk).map_err(|e| e.to_string())?;
        for i in 0..chunk.len() {
            min_txt = min_txt.min(cosine(got.row(i), want.row(chunk_i * 64 + i)));
        }
    }
    if min_txt < 0.9999 {
        errors.push(format!("text embedding min cosine {min_txt}"));
    }
    eprintln!(
        "{} ({}): texts {}/{} cleaned ok, tokens {}/{} ok, preprocess max {max_abs:.2e} mean {mean_abs:.2e}, image min cos {min_img:.6} ({} images), text min cos {min_txt:.6} ({} texts), {:.1}s",
        meta.model,
        name,
        cleaned.len() - bad_clean,
        cleaned.len(),
        tokens.len() - bad_tokens,
        tokens.len(),
        meta.image_ids.len(),
        texts.len(),
        started.elapsed().as_secs_f64()
    );
    if errors.is_empty() {
        Ok(())
    } else {
        Err(format!("{name}: {}", errors.join("; ")))
    }
}

#[test]
#[ignore = "loads the CLIP models; run with --ignored"]
fn clip_matches_python() {
    let Some(root) = fixtures_dir() else { return };
    let mut failures = Vec::new();
    for name in [
        "ViT-B-32",
        "xlm-roberta-base-ViT-B-32",
        "ViT-L-14",
        "xlm-roberta-large-ViT-H-14",
    ] {
        if !root.join("out/clip").join(name).join("meta.json").is_file() {
            eprintln!("SKIP {name}: no fixtures");
            continue;
        }
        if let Err(e) = check_model(&root, name) {
            failures.push(e);
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
