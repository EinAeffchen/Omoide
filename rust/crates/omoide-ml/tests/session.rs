//! P2-0: sessions load the default CLIP image model on CPU and on the GPU
//! providers this build links, and agree with each other.
//!
//! Uses the shared model cache `<os config dir>/omoide/models` (the dev
//! profile's) or `OMOIDE_TEST_MODELS_DIR`; skips when the model is missing.

use ndarray::Array4;
use omoide_ml::session::{CPU_PROVIDER, create_session, resolve_providers};
use ort::value::TensorRef;
use std::path::PathBuf;

const MODEL: &str = "clip/XLM-Roberta-Base-ViT-B-32__laion5b_s13b_b90k/visual/model.onnx";

fn model_path() -> Option<PathBuf> {
    let dir = std::env::var_os("OMOIDE_TEST_MODELS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| omoide_config::os_app_config_dir().join("models"));
    let path = dir.join(MODEL);
    if path.is_file() {
        Some(path)
    } else {
        eprintln!("SKIP: {} not found", path.display());
        None
    }
}

/// A deterministic non-trivial image batch (1×3×224×224).
fn input() -> Array4<f32> {
    Array4::from_shape_fn((1, 3, 224, 224), |(_, c, y, x)| {
        (((x * 7 + y * 13 + c * 29) % 255) as f32 / 127.5) - 1.0
    })
}

/// Shows the provider registration warnings (`RUST_LOG`, default `warn`).
fn init_logging() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .with_test_writer()
        .try_init();
}

fn embed(prefer_gpu: bool) -> Option<(Vec<f32>, Vec<&'static str>)> {
    init_logging();
    let path = model_path()?;
    let mut session = create_session(&path, prefer_gpu).expect("session");
    let providers = session.providers().to_vec();
    let meta = session.input_meta().expect("one input");
    assert_eq!(meta.shape[1..], [3, 224, 224], "{meta:?}");
    let image = input();
    let outputs = session
        .session
        .run(ort::inputs![
            meta.name.as_str() => TensorRef::from_array_view(&image).unwrap()
        ])
        .expect("run");
    let (shape, data) = outputs[0].try_extract_tensor::<f32>().expect("f32 output");
    assert_eq!(&shape[..], &[1, 512]);
    let embedding = data.to_vec();
    drop(outputs);
    // Steady-state timing: shows whether the GPU provider does the work.
    let start = std::time::Instant::now();
    for _ in 0..10 {
        session
            .session
            .run(ort::inputs![
                meta.name.as_str() => TensorRef::from_array_view(&image).unwrap()
            ])
            .expect("run");
    }
    eprintln!(
        "{providers:?}: {:.1} ms/run",
        start.elapsed().as_secs_f64() * 100.0
    );
    Some((embedding, providers))
}

fn cosine(a: &[f32], b: &[f32]) -> f32 {
    let dot: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
    let n = |v: &[f32]| v.iter().map(|x| x * x).sum::<f32>().sqrt();
    dot / (n(a) * n(b))
}

#[test]
fn cpu_session_runs_clip() {
    let Some((cpu, providers)) = embed(false) else {
        return;
    };
    assert_eq!(providers, [CPU_PROVIDER]);
    assert!(cpu.iter().all(|x| x.is_finite()));
}

#[test]
fn gpu_session_matches_cpu() {
    let (requested, uses_gpu) = resolve_providers(true);
    assert_eq!(requested.last(), Some(&CPU_PROVIDER));
    eprintln!("requested providers: {requested:?}");
    if !uses_gpu {
        eprintln!("SKIP: no GPU provider in this build ({requested:?})");
        return;
    }
    let Some((cpu, _)) = embed(false) else { return };
    let Some((gpu, providers)) = embed(true) else {
        return;
    };
    eprintln!("GPU session providers: {providers:?}");
    let sim = cosine(&cpu, &gpu);
    assert!(sim > 0.9999, "cosine(cpu, gpu) = {sim}");
}
