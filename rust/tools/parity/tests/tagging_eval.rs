//! End-to-end tagging accuracy gate (P2-12, PLAN.md §10.2): the
//! `scripts/evaluate_tagging.py` protocol on the tagging lab
//! (`.data/tagging-lab`, COCO128 plus the class-enriched COCO2017 validation
//! sample), scored by the Rust CLIP encoder, tag views and RAM++.
//!
//! Two checks:
//! 1. The harness: Python's stored scores (`*-predictions.json`) run
//!    through the Rust calibration (`fit_tag_threshold`, the legacy cutoffs,
//!    the RAM++ defaults) reproduce Python's holdout metrics exactly. The
//!    pilot's `evaluation.json` predates the 0.25 → 0.20 description cutoff
//!    change, so its `descriptions-*` rows are stale (F73) and skipped; the
//!    validation report is current and must match in full.
//! 2. The gate: Rust's own scores give holdout metrics that are not worse
//!    than Python's scores under the same (current) protocol. Python ran
//!    RAM++ on DirectML; when `ram-cpu-fp16-scores.npy`
//!    (`scripts/rust_port/dump_ram_lab_cpu.py`) exists, the reference uses
//!    Python's CPU RAM++ scores instead, which is what the Rust build runs
//!    (provider noise is not a port difference).
//!
//! `cargo test -p parity --test tagging_eval -- --ignored --nocapture`.
//! `OMOIDE_TAGGING_LAB` overrides the lab folder; `OMOIDE_EVAL_PREFER_GPU=1`
//! scores with the build's GPU providers (L1: TensorRT FP32/FP16).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use ndarray::{Array2, ArrayView2, Axis};
use ndarray_npy::read_npy;
use omoide_config::PhotoViews;
use omoide_ml::clip::{ClipEncoder, ensure_model_files};
use omoide_ml::cluster::rng::Pcg64;
use omoide_ml::ram::RamTagger;
use omoide_ml::tagging;
use parity::models_dir;
use serde::Deserialize;

const CLASSES: [(&str, u32); 14] = [
    ("person", 0),
    ("bicycle", 1),
    ("car", 2),
    ("bus", 5),
    ("bird", 14),
    ("cat", 15),
    ("dog", 16),
    ("horse", 17),
    ("bottle", 39),
    ("banana", 46),
    ("pizza", 53),
    ("chair", 56),
    ("potted plant", 58),
    ("laptop", 63),
];
const DEFAULT_CLIP_REPO: &str = "immich-app/XLM-Roberta-Base-ViT-B-32__laion5b_s13b_b90k";
const TARGET_PRECISION: f64 = 0.8;
const MODES: [(&str, PhotoViews); 3] = [
    ("center", PhotoViews::Center),
    ("full", PhotoViews::Full),
    ("multi", PhotoViews::Multi),
];

#[derive(Deserialize)]
struct Predictions {
    files: Vec<String>,
    tags: Vec<String>,
    train: Vec<usize>,
    test: Vec<usize>,
    labels: Vec<Vec<bool>>,
    scores: BTreeMap<String, Vec<Vec<f64>>>,
}

#[derive(Deserialize)]
struct Report {
    holdout: BTreeMap<String, Metrics>,
}

#[derive(Deserialize, Debug, Clone, Copy, PartialEq)]
struct Metrics {
    tp: usize,
    fp: usize,
    #[serde(rename = "fn")]
    fn_: usize,
}

impl Metrics {
    fn f1(&self) -> f64 {
        2.0 * self.tp as f64 / (2 * self.tp + self.fp + self.fn_).max(1) as f64
    }
}

#[derive(Deserialize)]
struct Manifest {
    images: Vec<ManifestImage>,
}

#[derive(Deserialize)]
struct ManifestImage {
    file: String,
    labels: Vec<String>,
}

fn lab_dir() -> Option<PathBuf> {
    let dir = std::env::var_os("OMOIDE_TAGGING_LAB")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../.data/tagging-lab")
        });
    if dir.join("coco-predictions.json").is_file() {
        Some(dir)
    } else {
        eprintln!(
            "tagging lab not found in {}; run scripts/tagging_lab_setup.py and scripts/evaluate_tagging.py (skipping)",
            dir.display()
        );
        None
    }
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> T {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// `Image.open(file).convert("RGB")` (libjpeg-turbo decodes like Pillow, F65).
fn load_rgb(path: &Path) -> image::RgbImage {
    let bytes = std::fs::read(path).unwrap();
    turbojpeg::decompress_image::<image::Rgb<u8>>(&bytes).unwrap()
}

/// The prediction sets of `evaluate_tagging.py` from a score table
/// (`name → rows × tags`): boolean `rows × tags` per configuration.
fn predict(
    scores: &BTreeMap<String, Array2<f64>>,
    labels: &Array2<bool>,
    train: &[usize],
    ram_cutoffs: &[f64],
) -> BTreeMap<String, Array2<bool>> {
    let tags = labels.ncols();
    let mut out = BTreeMap::new();
    let over = |values: &Array2<f64>, cut: &[f64]| {
        Array2::from_shape_fn(values.dim(), |(r, c)| values[(r, c)] > cut[c])
    };
    // Legacy cutoffs: clip(mean + 2 std, 0.15, ceiling) over the float32
    // training rows (axis-0 reductions accumulate row by row).
    let legacy = &scores["legacy-prompts"];
    let rows = train.len() as f32;
    let mut mean = vec![0f32; tags];
    for &r in train {
        for c in 0..tags {
            mean[c] += legacy[(r, c)] as f32;
        }
    }
    mean.iter_mut().for_each(|m| *m /= rows);
    let mut var = vec![0f32; tags];
    for &r in train {
        for c in 0..tags {
            let d = legacy[(r, c)] as f32 - mean[c];
            var[c] += d * d;
        }
    }
    for ceiling in [0.45, 0.30] {
        let cut: Vec<f64> = (0..tags)
            .map(|c| {
                let v = f64::from(mean[c] + 2.0 * (var[c] / rows).sqrt());
                v.clamp(0.15, ceiling)
            })
            .collect();
        let name = if ceiling == 0.30 { "0.3" } else { "0.45" };
        out.insert(format!("legacy-ceiling-{name}"), over(legacy, &cut));
    }
    for (mode, _) in MODES {
        let values = &scores[&format!("descriptions-{mode}")];
        out.insert(
            format!("descriptions-{mode}-fixed"),
            over(values, &[0.20; 14]),
        );
        let (pooled_s, pooled_l): (Vec<f64>, Vec<bool>) = train
            .iter()
            .flat_map(|&r| (0..tags).map(move |c| (r, c)))
            .map(|(r, c)| (values[(r, c)], labels[(r, c)]))
            .unzip();
        let base = tagging::fit_tag_threshold(&pooled_s, &pooled_l, 0.20, TARGET_PRECISION, 4);
        let cut: Vec<f64> = (0..tags)
            .map(|c| {
                let s: Vec<f64> = train.iter().map(|&r| values[(r, c)]).collect();
                let l: Vec<bool> = train.iter().map(|&r| labels[(r, c)]).collect();
                tagging::fit_tag_threshold(&s, &l, base, TARGET_PRECISION, 4)
            })
            .collect();
        out.insert(
            format!("descriptions-{mode}-calibrated"),
            over(values, &cut),
        );
    }
    let ram = &scores["ram-hybrid"];
    out.insert("ram-hybrid-default".into(), over(ram, ram_cutoffs));
    let cut: Vec<f64> = (0..tags)
        .map(|c| {
            let s: Vec<f64> = train.iter().map(|&r| ram[(r, c)]).collect();
            let l: Vec<bool> = train.iter().map(|&r| labels[(r, c)]).collect();
            tagging::fit_tag_threshold(&s, &l, ram_cutoffs[c], 0.9, 4)
        })
        .collect();
    out.insert("ram-hybrid-calibrated".into(), over(ram, &cut));
    out
}

fn holdout(
    predictions: &BTreeMap<String, Array2<bool>>,
    labels: &Array2<bool>,
    test: &[usize],
) -> BTreeMap<String, Metrics> {
    predictions
        .iter()
        .map(|(name, p)| {
            let (mut tp, mut fp, mut fn_) = (0, 0, 0);
            for &r in test {
                for c in 0..labels.ncols() {
                    match (p[(r, c)], labels[(r, c)]) {
                        (true, true) => tp += 1,
                        (true, false) => fp += 1,
                        (false, true) => fn_ += 1,
                        _ => {}
                    }
                }
            }
            (name.clone(), Metrics { tp, fp, fn_ })
        })
        .collect()
}

fn to_array(rows: &[Vec<f64>]) -> Array2<f64> {
    Array2::from_shape_fn((rows.len(), rows[0].len()), |(r, c)| rows[r][c])
}

struct Protocol {
    name: &'static str,
    predictions: Predictions,
    report: Report,
}

/// `old_matrix`: the template prompts averaged and normalized.
fn legacy_matrix(encoder: &ClipEncoder, names: &[String]) -> Array2<f32> {
    let prompts: Vec<String> = names
        .iter()
        .flat_map(|n| {
            tagging::PROMPT_TEMPLATES
                .iter()
                .map(move |t| t.replace("{tag}", n))
        })
        .collect();
    let refs: Vec<&str> = prompts.iter().map(String::as_str).collect();
    let old = encoder.encode_texts(&refs).unwrap();
    let k = tagging::PROMPT_TEMPLATES.len();
    let mut out = Array2::<f32>::zeros((names.len(), old.ncols()));
    for (i, mut row) in out.axis_iter_mut(Axis(0)).enumerate() {
        let chunk = old.slice(ndarray::s![i * k..(i + 1) * k, ..]);
        row.assign(&chunk.mean_axis(Axis(0)).unwrap());
        let norm = row.iter().map(|v| v * v).sum::<f32>().sqrt().max(1e-12);
        row.mapv_inplace(|v| v / norm);
    }
    out
}

fn scores_of(matrix: ArrayView2<f32>, features: &[Array2<f32>]) -> Array2<f64> {
    let mut out = Array2::<f64>::zeros((features.len(), matrix.nrows()));
    for (r, f) in features.iter().enumerate() {
        let s = tagging::aggregate_tag_scores(matrix, f.view());
        for (c, v) in s.iter().enumerate() {
            out[(r, c)] = f64::from(*v);
        }
    }
    out
}

#[test]
#[ignore = "loads CLIP and RAM++ and encodes 267 images; run with --ignored"]
fn tagging_accuracy_not_worse_than_python() {
    let Some(lab) = lab_dir() else { return };
    let names: Vec<String> = CLASSES.iter().map(|(n, _)| (*n).to_string()).collect();

    // Image list and labels: COCO128 (YOLO label files) + validation sample.
    let coco_dir = lab.join("coco128/images/train2017");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&coco_dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "jpg"))
        .collect();
    files.sort();
    let coco_count = files.len();
    let mut labels = Array2::<bool>::from_elem((coco_count, names.len()), false);
    for (r, file) in files.iter().enumerate() {
        let stem = file.file_stem().unwrap().to_str().unwrap();
        let label_file = lab.join(format!("coco128/labels/train2017/{stem}.txt"));
        let ids: Vec<u32> = std::fs::read_to_string(label_file)
            .unwrap_or_default()
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| l.split_whitespace().next().unwrap().parse().unwrap())
            .collect();
        for (c, (_, id)) in CLASSES.iter().enumerate() {
            labels[(r, c)] = ids.contains(id);
        }
    }
    let manifest: Manifest = read_json(&lab.join("validation/labels.json"));
    let mut validation: Vec<ManifestImage> = manifest.images;
    validation.sort_by(|a, b| a.file.cmp(&b.file));
    let mut all_labels = labels.clone().into_raw_vec_and_offset().0;
    for item in &validation {
        files.push(lab.join("validation").join(&item.file));
        all_labels.extend(names.iter().map(|n| item.labels.contains(n)));
    }
    let all_labels = Array2::from_shape_vec((files.len(), names.len()), all_labels).unwrap();

    let protocols = [
        Protocol {
            name: "coco128 pilot",
            predictions: read_json(&lab.join("coco-predictions.json")),
            report: read_json(&lab.join("evaluation.json")),
        },
        Protocol {
            name: "validation",
            predictions: read_json(&lab.join("validation-predictions.json")),
            report: read_json(&lab.join("validation-evaluation-vision_model_fp16.json")),
        },
    ];

    // Split and labels match Python's.
    let mut permutation: Vec<usize> = (0..coco_count).collect();
    Pcg64::new(90427).shuffle(&mut permutation);
    let pilot = &protocols[0].predictions;
    assert_eq!(pilot.train, permutation[..coco_count / 2], "split");
    assert_eq!(pilot.test, permutation[coco_count / 2..], "split");
    for p in &protocols {
        assert_eq!(p.predictions.tags, names);
        let n = p.predictions.files.len();
        let got: Vec<String> = files[..n]
            .iter()
            .map(|f| f.file_name().unwrap().to_str().unwrap().to_string())
            .collect();
        assert_eq!(p.predictions.files, got, "{}: files", p.name);
        let want = Array2::from_shape_fn((n, names.len()), |(r, c)| p.predictions.labels[r][c]);
        assert_eq!(
            want,
            all_labels.slice(ndarray::s![..n, ..]),
            "{}: labels",
            p.name
        );
    }

    // RAM++ (the fp16 export Python used) and its default cutoffs.
    let ram_path = lab.join("ram/onnx/vision_model_fp16.onnx");
    let gpu = std::env::var("OMOIDE_EVAL_PREFER_GPU").is_ok_and(|v| v == "1");
    let mut ram = RamTagger::new(&ram_path, gpu).unwrap();
    let supported: Vec<&str> = names
        .iter()
        .map(String::as_str)
        .filter(|n| ram.index.contains_key(*n))
        .collect();
    let ram_cutoffs: Vec<f64> = names
        .iter()
        .map(|n| {
            ram.index
                .get(n.as_str())
                .map_or(0.20, |&i| f64::from(ram.thresholds[i]))
        })
        .collect();

    // Python's RAM++ on CPU, NaN for tags RAM++ lacks.
    let ram_cpu: Option<Array2<f64>> = {
        let path = lab.join("ram-cpu-fp16-scores.npy");
        path.is_file().then(|| read_npy(path).unwrap())
    };
    println!(
        "RAM++ reference: {}",
        if ram_cpu.is_some() {
            "Python CPU"
        } else {
            "Python DirectML"
        }
    );

    // 1. Harness check on Python's scores; keeps them as the reference.
    let mut errors = Vec::new();
    let mut reference = Vec::new();
    for p in &protocols {
        let mut scores: BTreeMap<String, Array2<f64>> = p
            .predictions
            .scores
            .iter()
            .map(|(k, v)| (k.clone(), to_array(v)))
            .collect();
        let n = p.predictions.files.len();
        let labels = all_labels.slice(ndarray::s![..n, ..]).to_owned();
        let directml = holdout(
            &predict(&scores, &labels, &p.predictions.train, &ram_cutoffs),
            &labels,
            &p.predictions.test,
        );
        let got = &directml;
        for (name, want) in &p.report.holdout {
            let stale = p.name == "coco128 pilot" && name.starts_with("descriptions-");
            if !stale && got.get(name) != Some(want) {
                errors.push(format!(
                    "{}: harness {name}: {:?} vs Python {want:?}",
                    p.name,
                    directml.get(name)
                ));
            }
        }
        if let Some(cpu) = &ram_cpu {
            let ram = scores.get_mut("ram-hybrid").unwrap();
            for r in 0..n {
                for c in 0..names.len() {
                    if !cpu[(r, c)].is_nan() {
                        ram[(r, c)] = cpu[(r, c)];
                    }
                }
            }
        }
        reference.push(holdout(
            &predict(&scores, &labels, &p.predictions.train, &ram_cutoffs),
            &labels,
            &p.predictions.test,
        ));
    }
    println!("harness on Python scores: {} mismatches", errors.len());
    assert!(errors.is_empty(), "{}", errors.join("\n"));

    // 2. Rust scores.
    let repo = std::env::var("OMOIDE_EVAL_CLIP_REPO").unwrap_or_else(|_| DEFAULT_CLIP_REPO.into());
    let encoder =
        ClipEncoder::new(&ensure_model_files(&repo, &models_dir()).unwrap(), gpu).unwrap();
    let vectors = tagging::build_tag_vector_map(&names, &IndexMap::new(), &encoder).unwrap();
    let mut new_matrix = Array2::<f32>::zeros((names.len(), vectors[0].len()));
    for (i, v) in vectors.values().enumerate() {
        new_matrix.row_mut(i).assign(v);
    }
    let old_matrix = legacy_matrix(&encoder, &names);
    let started = std::time::Instant::now();
    let images: Vec<image::RgbImage> = files.iter().map(|f| load_rgb(f)).collect();
    let mut rust: BTreeMap<String, Array2<f64>> = BTreeMap::new();
    let mut center = Vec::new();
    for (mode_name, mode) in MODES {
        let t = std::time::Instant::now();
        let features: Vec<Array2<f32>> = images
            .iter()
            .map(|img| {
                encoder
                    .encode_images(&tagging::make_tag_views(img, mode))
                    .unwrap()
            })
            .collect();
        println!("CLIP {mode_name}: {:.1} s", t.elapsed().as_secs_f64());
        rust.insert(
            format!("descriptions-{mode_name}"),
            scores_of(new_matrix.view(), &features),
        );
        if mode_name == "center" {
            center = features;
        }
    }
    rust.insert(
        "legacy-prompts".into(),
        scores_of(old_matrix.view(), &center),
    );
    let t = std::time::Instant::now();
    let mut ram_values = rust["descriptions-full"].clone();
    for (r, img) in images.iter().enumerate() {
        for (tag, score) in ram.predict(img, &supported).unwrap() {
            let c = names.iter().position(|n| *n == tag).unwrap();
            ram_values[(r, c)] = f64::from(score);
        }
    }
    println!("RAM++: {:.1} s", t.elapsed().as_secs_f64());
    if let Some(cpu) = &ram_cpu {
        let max = ndarray::Zip::from(cpu)
            .and(&ram_values)
            .fold(
                0f64,
                |m, a, b| if a.is_nan() { m } else { m.max((a - b).abs()) },
            );
        println!("score ram-hybrid: max |Rust - Python CPU| {max:.2e}");
        // GPU providers aren't bit-exact (F74); there only the F1 gate applies.
        if max > 1e-4 && !gpu {
            errors.push(format!(
                "RAM++ scores differ from Python on CPU by {max:.2e}"
            ));
        }
    }
    rust.insert("ram-hybrid".into(), ram_values);
    println!("Rust scoring: {:.1} s", started.elapsed().as_secs_f64());

    for (p, reference) in protocols.iter().zip(&reference) {
        let n = p.predictions.files.len();
        println!(
            "--- {} ({n} images, {} held out)",
            p.name,
            p.predictions.test.len()
        );
        for (name, want) in &p.predictions.scores {
            let mine = &rust[name];
            let max = (0..n)
                .flat_map(|r| (0..names.len()).map(move |c| (r, c)))
                .map(|(r, c)| (mine[(r, c)] - want[r][c]).abs())
                .fold(0f64, f64::max);
            println!("score {name}: max |Rust - Python run| {max:.2e}");
        }
        let scores: BTreeMap<String, Array2<f64>> = rust
            .iter()
            .map(|(k, v)| (k.clone(), v.slice(ndarray::s![..n, ..]).to_owned()))
            .collect();
        let labels = all_labels.slice(ndarray::s![..n, ..]).to_owned();
        let got = holdout(
            &predict(&scores, &labels, &p.predictions.train, &ram_cutoffs),
            &labels,
            &p.predictions.test,
        );
        for (name, want) in reference {
            let g = got[name];
            let verdict = if g.f1() + 1e-12 < want.f1() {
                errors.push(format!(
                    "{}: {name} F1 {:.4} < Python {:.4}",
                    p.name,
                    g.f1(),
                    want.f1()
                ));
                "WORSE"
            } else {
                "ok"
            };
            println!(
                "{name:32} Rust F1 {:.4} ({}/{}/{})  Python F1 {:.4} ({}/{}/{})  {verdict}",
                g.f1(),
                g.tp,
                g.fp,
                g.fn_,
                want.f1(),
                want.tp,
                want.fp,
                want.fn_
            );
        }
    }
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}
