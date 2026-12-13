//! L1 (PLAN.md §16 F74, F76): TensorRT FP16 against TensorRT FP32 and CPU on
//! real images, one mode per process so GPU memory and cold/warm engine loads
//! are measured cleanly. `scripts/rust_port/validate_tensorrt_fp16.py` runs it
//! in the `gpu-validation` image and compares the dumps.
//!
//! - `OMOIDE_L1_MODE`: `cpu`, `fp32` (TensorRT FP32) or `fp16` (TensorRT FP16,
//!   with `OMOIDE_TENSORRT_FP16=1`).
//! - `OMOIDE_L1_IMAGES`: a folder of `.jpg`/`.png` images (sorted).
//! - `OMOIDE_L1_OUT`: the JSON file to write.
//! - `OMOIDE_TEST_MODELS_DIR`: models with the default CLIP and `buffalo_l`.
//!
//! CLIP embeds each image alone (batch 1, like a scan); faces run the full
//! detection + flip-TTA recognition at the default threshold 0.5.

use std::path::{Path, PathBuf};
use std::time::Instant;

use omoide_ml::clip::ClipEncoder;
use omoide_ml::cv::Mat;
use omoide_ml::faces::FaceAnalyzer;
use serde_json::{Value, json};

const CLIP: &str = "clip/XLM-Roberta-Base-ViT-B-32__laion5b_s13b_b90k";

/// Used GPU memory in MiB (first GPU), `None` without `nvidia-smi`.
fn gpu_memory() -> Option<u64> {
    let out = std::process::Command::new("nvidia-smi")
        .args(["--query-gpu=memory.used", "--format=csv,noheader,nounits"])
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()?
        .trim()
        .parse()
        .ok()
}

fn normalized(v: &[f32]) -> Vec<f32> {
    let n = v
        .iter()
        .map(|x| x * x)
        .sum::<f32>()
        .sqrt()
        .max(f32::EPSILON);
    v.iter().map(|x| x / n).collect()
}

#[test]
#[ignore = "GPU validation; run through scripts/rust_port/validate_tensorrt_fp16.py"]
fn tensorrt_fp16_dump() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .try_init();
    let mode = std::env::var("OMOIDE_L1_MODE").expect("OMOIDE_L1_MODE");
    let gpu = match mode.as_str() {
        "cpu" => false,
        "fp32" | "fp16" => true,
        other => panic!("unknown OMOIDE_L1_MODE {other:?}"),
    };
    // The driver sets the switch the sessions read (no `set_var` here).
    let fp16 = std::env::var("OMOIDE_TENSORRT_FP16").is_ok_and(|v| v == "1");
    assert_eq!(
        fp16,
        mode == "fp16",
        "set OMOIDE_TENSORRT_FP16=1 exactly for fp16"
    );
    let images_dir = PathBuf::from(std::env::var_os("OMOIDE_L1_IMAGES").expect("OMOIDE_L1_IMAGES"));
    let out = PathBuf::from(std::env::var_os("OMOIDE_L1_OUT").expect("OMOIDE_L1_OUT"));
    let models =
        PathBuf::from(std::env::var_os("OMOIDE_TEST_MODELS_DIR").expect("OMOIDE_TEST_MODELS_DIR"));
    let mut files: Vec<PathBuf> = std::fs::read_dir(&images_dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| {
            p.extension().is_some_and(|e| {
                matches!(
                    e.to_ascii_lowercase().to_str(),
                    Some("jpg" | "jpeg" | "png")
                )
            })
        })
        .collect();
    files.sort();
    assert!(!files.is_empty(), "no images in {}", images_dir.display());
    let images: Vec<image::RgbImage> = files
        .iter()
        .map(|f| image::open(f).unwrap().to_rgb8())
        .collect();
    let name = |p: &Path| p.file_name().unwrap().to_string_lossy().into_owned();

    let baseline = gpu_memory();
    // CLIP: load + first image is the cold cost (TensorRT builds or loads
    // its engine there), the rest the warm per-image time.
    let start = Instant::now();
    let clip = ClipEncoder::new(&models.join(CLIP), gpu).unwrap();
    let first = clip.encode_images(&images[..1]).unwrap();
    let clip_load = start.elapsed().as_secs_f64();
    let mut clip_rows = vec![first.row(0).to_vec()];
    let start = Instant::now();
    for img in &images[1..] {
        clip_rows.push(
            clip.encode_images(std::slice::from_ref(img))
                .unwrap()
                .row(0)
                .to_vec(),
        );
    }
    let clip_ms = start.elapsed().as_secs_f64() * 1000.0 / (images.len() - 1).max(1) as f64;
    let after_clip = gpu_memory();

    let start = Instant::now();
    let mut faces = FaceAnalyzer::new(&models, "buffalo_l", 0.5, gpu).unwrap();
    let mats: Vec<Mat> = images.iter().map(Mat::from_rgb).collect();
    let first = faces.analyze(&mats[0]).unwrap();
    let face_load = start.elapsed().as_secs_f64();
    let mut face_rows = vec![first];
    let start = Instant::now();
    for mat in &mats[1..] {
        face_rows.push(faces.analyze(mat).unwrap());
    }
    let face_ms = start.elapsed().as_secs_f64() * 1000.0 / (mats.len() - 1).max(1) as f64;
    let after_faces = gpu_memory();

    // CLIP's providers are in its "Loaded … with providers" log line.
    let providers = json!({
        "detector": faces.detector.session().providers(),
        "recognizer": faces.recognizer.session().providers(),
    });
    let items: Vec<Value> = files
        .iter()
        .zip(clip_rows)
        .zip(face_rows)
        .map(|((file, clip), faces)| {
            json!({
                "file": name(file),
                "clip": normalized(&clip),
                "faces": faces.iter().map(|f| json!({
                    "bbox": f.bbox,
                    "score": f.det_score,
                    "kps": f.kps,
                    "embedding": f.embedding.as_deref().map(normalized),
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    let face_count: usize = items
        .iter()
        .map(|i| i["faces"].as_array().unwrap().len())
        .sum();
    let report = json!({
        "mode": mode,
        "providers": providers,
        "images": files.len(),
        "faces": face_count,
        "clip_load_s": clip_load,
        "clip_ms_per_image": clip_ms,
        "face_load_s": face_load,
        "face_ms_per_image": face_ms,
        "gpu_memory_mib": {"baseline": baseline, "after_clip": after_clip, "after_faces": after_faces},
        "items": items,
    });
    eprintln!(
        "L1 {mode}: {} images, {face_count} faces; CLIP load {clip_load:.1} s, {clip_ms:.2} ms/image; faces load {face_load:.1} s, {face_ms:.2} ms/image; GPU MiB {baseline:?} -> {after_clip:?} -> {after_faces:?}; providers {providers}",
        files.len()
    );
    std::fs::write(&out, serde_json::to_vec(&report).unwrap()).unwrap();
}
