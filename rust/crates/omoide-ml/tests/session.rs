//! P2-0: sessions load the pipeline's models on CPU and on the GPU providers
//! this build links (TensorRT with its profiles, CUDA, DirectML), and agree
//! with each other. Prints load time and steady-state ms/run per provider
//! set, so a GPU run shows whether the GPU provider does the work.
//!
//! Uses the shared model cache `<os config dir>/omoide/models` (the dev
//! profile's) or `OMOIDE_TEST_MODELS_DIR`; skips models that are missing.
//! The GPU Docker run: `rust/tools/gpu-smoke/run.sh`.

use std::path::PathBuf;
use std::time::Instant;

use image::RgbImage;
use ndarray::ArrayD;
use omoide_ml::ram::RamTagger;
use omoide_ml::session::{
    CPU_PROVIDER, SessionOptions, create_session, create_session_with, resolve_providers,
};
use ort::value::TensorRef;

const CLIP: &str = "clip/XLM-Roberta-Base-ViT-B-32__laion5b_s13b_b90k/visual/model.onnx";
const ARCFACE: &str = "models/buffalo_l/w600k_r50.onnx";
const SCRFD: &str = "models/buffalo_l/det_10g.onnx";
const RAM: &str = "ram/recognize-anything-plus-model-ONNX/onnx/vision_model_fp16.onnx";

fn model_path(rel: &str) -> Option<PathBuf> {
    let dir = std::env::var_os("OMOIDE_TEST_MODELS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| omoide_config::os_app_config_dir().join("models"));
    let path = dir.join(rel);
    if path.is_file() {
        Some(path)
    } else {
        eprintln!("SKIP: {} not found", path.display());
        None
    }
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

/// A deterministic non-trivial input of `shape` in [-1, 1].
fn input(shape: &[usize]) -> ArrayD<f32> {
    ArrayD::from_shape_fn(shape, |ix| {
        let s: usize = (0..shape.len()).map(|i| ix[i] * (7 + 6 * i)).sum();
        ((s % 255) as f32 / 127.5) - 1.0
    })
}

/// Runs the model's single input `shape` on CPU or the GPU providers: the
/// first output, the providers and the steady-state ms/run.
fn run_model(
    rel: &str,
    shape: &[usize],
    options: &SessionOptions,
    prefer_gpu: bool,
) -> Option<(Vec<f32>, Vec<&'static str>)> {
    init_logging();
    let path = model_path(rel)?;
    let start = Instant::now();
    let mut session = create_session_with(&path, prefer_gpu, options).expect("session");
    let providers = session.providers().to_vec();
    let name = session.input_meta().expect("one input").name;
    let x = input(shape);
    let mut run = || {
        let outputs = session
            .session
            .run(ort::inputs![name.as_str() => TensorRef::from_array_view(&x).unwrap()])
            .expect("run");
        let (_, data) = outputs[0].try_extract_tensor::<f32>().expect("f32 output");
        data.to_vec()
    };
    let out = run();
    let load = start.elapsed().as_secs_f64();
    let start = Instant::now();
    for _ in 0..10 {
        run();
    }
    eprintln!(
        "{rel} {providers:?}: load + 1st run {load:.1} s, {:.2} ms/run",
        start.elapsed().as_secs_f64() * 100.0
    );
    Some((out, providers))
}

fn cosine(a: &[f32], b: &[f32]) -> f32 {
    let dot: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
    let n = |v: &[f32]| v.iter().map(|x| x * x).sum::<f32>().sqrt();
    dot / (n(a) * n(b))
}

/// The GPU providers of this build, or `None` (skip) without any.
fn gpu_build() -> Option<Vec<&'static str>> {
    init_logging();
    let (requested, uses_gpu) = resolve_providers(true);
    assert_eq!(requested.last(), Some(&CPU_PROVIDER));
    eprintln!("requested providers: {requested:?}");
    if !uses_gpu {
        eprintln!("SKIP: no GPU provider in this build");
        return None;
    }
    Some(requested)
}

fn compare(rel: &str, shape: &[usize], options: &SessionOptions, min_cosine: f32) {
    let Some(_) = gpu_build() else { return };
    let Some((cpu, _)) = run_model(rel, shape, options, false) else {
        return;
    };
    let (gpu, providers) = run_model(rel, shape, options, true).expect("model present");
    assert_ne!(providers, [CPU_PROVIDER], "GPU session fell back to CPU");
    let sim = cosine(&cpu, &gpu);
    eprintln!("{rel}: cosine(cpu, gpu) = {sim:.7}");
    assert!(sim > min_cosine, "cosine(cpu, gpu) = {sim}");
}

#[test]
fn cpu_session_runs_clip() {
    init_logging();
    let Some(path) = model_path(CLIP) else { return };
    let session = create_session(&path, false).expect("session");
    assert_eq!(session.providers(), [CPU_PROVIDER]);
    let meta = session.input_meta().expect("one input");
    assert_eq!(meta.shape[1..], [3, 224, 224], "{meta:?}");
}

#[test]
fn gpu_clip_matches_cpu() {
    compare(CLIP, &[1, 3, 224, 224], &SessionOptions::default(), 0.9999);
}

#[test]
fn gpu_arcface_matches_cpu() {
    compare(
        ARCFACE,
        &[1, 3, 112, 112],
        &SessionOptions::default(),
        0.9999,
    );
}

#[test]
fn gpu_scrfd_matches_cpu() {
    // `Scrfd::new`'s options for the default det_size (640, 640).
    let options = SessionOptions::default()
        .with_dim(None, 2, 640, 640)
        .with_dim(None, 3, 640, 640);
    compare(SCRFD, &[1, 3, 640, 640], &options, 0.9999);
}

/// RAM++ through `RamTagger` (its own TensorRT profile for `label_embed`):
/// all labels, then a subset (a different `label_embed` row count).
#[test]
fn gpu_ram_matches_cpu() {
    let Some(_) = gpu_build() else { return };
    let Some(path) = model_path(RAM) else { return };
    init_logging();
    let tags = std::fs::read_to_string(
        path.parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("ram_tag_list.txt"),
    )
    .expect("tag list");
    let labels: Vec<String> = tags.lines().map(omoide_ml::ram::casefold).collect();
    let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
    let image = RgbImage::from_fn(640, 480, |x, y| {
        image::Rgb([(x % 256) as u8, (y % 256) as u8, ((x * y) % 251) as u8])
    });
    let mut scores = Vec::new();
    for prefer_gpu in [false, true] {
        let start = Instant::now();
        let mut tagger = RamTagger::new(&path, prefer_gpu).expect("RAM++");
        let all = tagger.predict(&image, &labels).expect("predict");
        let load = start.elapsed().as_secs_f64();
        let some = tagger
            .predict(&image, &labels[..100])
            .expect("predict subset");
        let start = Instant::now();
        for _ in 0..5 {
            tagger.predict(&image, &labels).expect("predict");
        }
        eprintln!(
            "{RAM} gpu={prefer_gpu}: load + 1st run {load:.1} s, {:.1} ms/run",
            start.elapsed().as_secs_f64() * 200.0
        );
        for ((name, a), (other, b)) in some.iter().zip(&all) {
            assert_eq!(name, other);
            assert!((a - b).abs() < 1e-3, "{name}: subset {a} vs all {b}");
        }
        scores.push(all);
    }
    let max_diff = scores[0]
        .iter()
        .zip(&scores[1])
        .map(|(a, b)| (a.1 - b.1).abs())
        .fold(0.0f32, f32::max);
    eprintln!("{RAM}: max |cpu - gpu| score = {max_diff:.2e}");
    assert!(max_diff < 1e-2, "max score diff {max_diff}");
}
