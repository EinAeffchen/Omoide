//! Tag scoring (PLAN.md §5.5, A8): the database-free parts of
//! `app/tagging.py`, `app/tagging_features.py`, `app/tagging_presets.py` and
//! `app/tagging_service.py::TagDetector`. Queries (feedback rows, cached
//! features, stored embeddings) are done by the caller (`omoide-tasks`) and
//! passed in.

mod presets;

use std::collections::{BTreeSet, HashMap};

use image::RgbImage;
use indexmap::IndexMap;
use ndarray::{Array1, Array2, ArrayView2, Axis};
use omoide_config::{PhotoViews, TaggingBackend, TaggingSettings};

use crate::MlError;
use crate::clip::ClipEncoder;
use crate::clip::text::py_is_space;
use crate::pillow::{Resample, resize_rgb};
use crate::ram::RamTagger;

pub use presets::{clip_presets, ram_presets};

/// Fallback for tags without a measured preset or enough explicit feedback.
pub const SIMILARITY_THRESHOLD: f64 = 0.20;

/// Legacy prompts retained for reproducible comparisons in the evaluation tools.
pub const PROMPT_TEMPLATES: [&str; 4] = [
    "{tag}",
    "a photo of {tag}",
    "a photo of a {tag}",
    "a picture of {tag}",
];

/// `TAG_DESCRIPTIONS`: visual evidence per (lowercased) tag.
pub const TAG_DESCRIPTIONS: &[(&str, &[&str])] = &[
    ("person", &["a person", "people"]),
    ("man", &["a man", "men"]),
    ("woman", &["a woman", "women"]),
    ("kids / children", &["a child", "children"]),
    ("baby", &["a baby", "an infant"]),
    ("dog", &["a dog", "dogs"]),
    ("cat", &["a cat", "cats"]),
    ("pet", &["a pet dog", "a pet cat"]),
    (
        "work / office",
        &["an office", "people working in an office"],
    ),
    (
        "school / university",
        &["a school", "a university campus", "a classroom"],
    ),
    ("city / urban", &["a city", "an urban street"]),
    ("beach / coast", &["a beach", "a coastline"]),
    ("forest / woods", &["a forest", "woodland"]),
    (
        "restaurant / cafe / bar",
        &["a restaurant", "a cafe", "a bar"],
    ),
    ("museum / gallery", &["a museum", "an art gallery"]),
    ("airport / station", &["an airport", "a railway station"]),
    (
        "eating / dining",
        &["people eating a meal", "people dining"],
    ),
    (
        "cooking / baking",
        &["someone cooking food", "someone baking"],
    ),
    ("hiking / walking", &["someone hiking", "people walking"]),
    (
        "skiing / snowboarding",
        &["someone skiing", "someone snowboarding"],
    ),
    (
        "music / playing instrument",
        &["someone playing a musical instrument"],
    ),
    ("car / vehicle", &["a car", "a motor vehicle"]),
    ("food / drink", &["food", "a drink"]),
    ("flowers / plants", &["flowers", "plants"]),
    ("architecture / buildings", &["architecture", "buildings"]),
    ("group photo", &["a group of people posing together"]),
    ("black and white", &["a black and white photograph"]),
    (
        "close-up / macro",
        &["a close-up photograph", "a macro photograph"],
    ),
];

/// `AutoTagger.default_tags`.
pub const DEFAULT_TAGS: &[&str] = &[
    "home",
    "work / office",
    "school / university",
    "outdoors",
    "indoors",
    "city / urban",
    "nature",
    "beach / coast",
    "mountains",
    "forest / woods",
    "park",
    "restaurant / cafe / bar",
    "museum / gallery",
    "airport / station",
    "travel / trip",
    "road trip",
    "birthday",
    "party",
    "wedding",
    "anniversary",
    "graduation",
    "halloween",
    "vacation",
    "concert / live music",
    "festival",
    "sports event",
    "conference",
    "person",
    "man",
    "woman",
    "couple",
    "group photo",
    "kids / children",
    "baby",
    "pet",
    "dog",
    "cat",
    "eating / dining",
    "cooking / baking",
    "bbq",
    "sports",
    "hiking / walking",
    "running",
    "cycling",
    "skiing / snowboarding",
    "swimming",
    "shopping",
    "music / playing instrument",
    "art / crafting",
    "gardening",
    "food / drink",
    "architecture / buildings",
    "car / vehicle",
    "flowers / plants",
    "art / design",
    "fashion / outfit",
    "technology / gadgets",
    "spring",
    "summer",
    "autumn / fall",
    "winter",
    "morning",
    "afternoon",
    "evening / night",
    "sunrise / sunset",
    "funny / humorous",
    "candid",
    "posed",
    "sentimental / nostalgic",
    "relaxing / calm",
    "action / dynamic",
    "landscape",
    "portrait",
    "black and white",
    "close-up / macro",
    "panorama",
    "blurry / abstract",
    "scenic",
];

/// `tagging_features.VIEW_VERSION`.
pub const VIEW_VERSION: &str = "views-v1";

/// Python's `str.strip()`.
pub fn py_strip(s: &str) -> &str {
    s.trim_matches(py_is_space)
}

/// `sanitize_custom_tag_list`: stripped, non-empty, deduplicated
/// case-insensitively (first spelling wins), order kept.
pub fn sanitize_custom_tag_list<S: AsRef<str>>(raw_tags: &[S]) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for raw in raw_tags {
        let cleaned = py_strip(raw.as_ref());
        if cleaned.is_empty() {
            continue;
        }
        if seen.insert(cleaned.to_lowercase()) {
            out.push(cleaned.to_owned());
        }
    }
    out
}

/// `re.split(r"\s+/\s+", tag)`.
fn split_slash(tag: &str) -> Vec<&str> {
    let chars: Vec<(usize, char)> = tag.char_indices().collect();
    let mut parts = Vec::new();
    let (mut start, mut i) = (0usize, 0usize);
    while i < chars.len() {
        // A match begins at a whitespace run that ends right before '/'
        // and continues with at least one whitespace after it.
        if py_is_space(chars[i].1) {
            let mut j = i;
            while j < chars.len() && py_is_space(chars[j].1) {
                j += 1;
            }
            if j < chars.len()
                && chars[j].1 == '/'
                && j + 1 < chars.len()
                && py_is_space(chars[j + 1].1)
            {
                let mut k = j + 1;
                while k < chars.len() && py_is_space(chars[k].1) {
                    k += 1;
                }
                parts.push(&tag[start..chars[i].0]);
                start = chars.get(k).map_or(tag.len(), |c| c.0);
                i = k;
                continue;
            }
            i = j;
            continue;
        }
        i += 1;
    }
    parts.push(&tag[start..]);
    parts
}

/// `tag_descriptions(tag, overrides)`.
pub fn tag_descriptions(tag: &str, overrides: &IndexMap<String, Vec<String>>) -> Vec<String> {
    let key = py_strip(tag).to_lowercase();
    let custom = overrides
        .iter()
        .find(|(name, _)| py_strip(name).to_lowercase() == key)
        .map(|(_, value)| value);
    if let Some(custom) = custom {
        let cleaned = sanitize_custom_tag_list(custom);
        if !cleaned.is_empty() {
            return cleaned;
        }
    }
    if let Some((_, descriptions)) = TAG_DESCRIPTIONS.iter().find(|(k, _)| *k == key) {
        return descriptions.iter().map(|s| (*s).to_owned()).collect();
    }
    split_slash(tag)
        .into_iter()
        .map(py_strip)
        .filter(|p| !p.is_empty())
        .map(str::to_owned)
        .collect()
}

/// `fit_tag_threshold`: the threshold with the highest recall meeting
/// `target_precision` on explicit labels; `default` for sparse data.
pub fn fit_tag_threshold(
    scores: &[f64],
    labels: &[bool],
    default: f64,
    target_precision: f64,
    min_examples: usize,
) -> f64 {
    let (scores, labels): (Vec<f64>, Vec<bool>) = scores
        .iter()
        .zip(labels)
        .filter(|(s, _)| s.is_finite())
        .map(|(s, l)| (*s, *l))
        .unzip();
    let positives = labels.iter().filter(|l| **l).count();
    if positives < min_examples || labels.len() - positives < min_examples {
        return default;
    }
    let mut values = scores.clone();
    values.sort_by(f64::total_cmp);
    values.dedup();
    let mut candidates = vec![values[0] - 1e-5];
    candidates.extend(values.windows(2).map(|w| (w[0] + w[1]) / 2.0));
    let mut best: Option<(f64, f64, f64)> = None;
    for threshold in candidates {
        let mut count = 0usize;
        let mut true_positive = 0usize;
        for (s, l) in scores.iter().zip(&labels) {
            if *s > threshold {
                count += 1;
                true_positive += usize::from(*l);
            }
        }
        if count == 0 {
            continue;
        }
        let precision = true_positive as f64 / count as f64;
        let recall = true_positive as f64 / positives as f64;
        if precision < target_precision {
            continue;
        }
        let better = match best {
            None => true,
            Some((r, p, _)) => (recall, precision) > (r, p),
        };
        if better {
            best = Some((recall, precision, threshold));
        }
    }
    best.map_or(default, |b| b.2)
}

/// `aggregate_tag_scores`: per tag, the best match over all views/scenes
/// (`-1` without vectors).
pub fn aggregate_tag_scores(tag_matrix: ArrayView2<f32>, vectors: ArrayView2<f32>) -> Array1<f32> {
    if vectors.nrows() == 0 {
        return Array1::from_elem(tag_matrix.nrows(), -1.0);
    }
    let products = tag_matrix.dot(&vectors.t());
    products.map_axis(Axis(1), |row| {
        // numpy's max propagates NaN.
        row.iter().copied().fold(f32::NEG_INFINITY, |a, b| {
            if a.is_nan() || b.is_nan() {
                f32::NAN
            } else {
                a.max(b)
            }
        })
    })
}

/// `calibrate_tag_thresholds`: the stable fallback (library composition must
/// not change whether a photo gets a tag).
pub fn calibrate_tag_thresholds(
    tag_matrix: ArrayView2<f32>,
    _sample_embeddings: ArrayView2<f32>,
) -> Array1<f32> {
    Array1::from_elem(tag_matrix.nrows(), SIMILARITY_THRESHOLD as f32)
}

/// Text embeddings for [`build_tag_vector_map`] (the CLIP encoder; tests
/// substitute their own).
pub trait TextEncoder {
    fn encode_texts(&self, texts: &[&str]) -> Result<Array2<f32>, MlError>;
}

impl TextEncoder for ClipEncoder {
    fn encode_texts(&self, texts: &[&str]) -> Result<Array2<f32>, MlError> {
        ClipEncoder::encode_texts(self, texts)
    }
}

/// `build_tag_vector_map`: per tag, the normalized mean of its description
/// prompts (`d`, `a photo of d`, `a photograph showing d`).
pub fn build_tag_vector_map(
    tags: &[String],
    descriptions: &IndexMap<String, Vec<String>>,
    encoder: &dyn TextEncoder,
) -> Result<IndexMap<String, Array1<f32>>, MlError> {
    if tags.is_empty() {
        return Ok(IndexMap::new());
    }
    let mut prompts = Vec::new();
    let mut ranges = Vec::with_capacity(tags.len());
    for tag in tags {
        let start = prompts.len();
        for d in tag_descriptions(tag, descriptions) {
            prompts.push(d.clone());
            prompts.push(format!("a photo of {d}"));
            prompts.push(format!("a photograph showing {d}"));
        }
        ranges.push((start, prompts.len()));
    }
    let refs: Vec<&str> = prompts.iter().map(String::as_str).collect();
    let embeddings = encoder.encode_texts(&refs)?;
    let mut vectors = IndexMap::new();
    for (tag, (start, end)) in tags.iter().zip(ranges) {
        let chunk = embeddings.slice(ndarray::s![start..end, ..]);
        let n = (end - start) as f32;
        let mut averaged = chunk.sum_axis(Axis(0)).mapv(|v| v / n);
        let norm = averaged.iter().map(|v| v * v).sum::<f32>().sqrt();
        if norm > 0.0 {
            averaged.mapv_inplace(|v| v / norm);
        }
        vectors.insert(tag.clone(), averaged);
    }
    Ok(vectors)
}

/// `feature_recipe(model_name, mode)`.
pub fn feature_recipe(model_name: &str, mode: PhotoViews) -> String {
    format!("{model_name}:{VIEW_VERSION}:{}", photo_views_name(mode))
}

pub fn photo_views_name(mode: PhotoViews) -> &'static str {
    match mode {
        PhotoViews::Center => "center",
        PhotoViews::Full => "full",
        PhotoViews::Multi => "multi",
    }
}

/// Python's `round()` for a non-negative float (half to even).
fn py_round(v: f64) -> i64 {
    v.round_ties_even() as i64
}

/// `ImageOps.pad(image, size, BICUBIC, color)` (centered).
fn pad(image: &RgbImage, size: (u32, u32), color: [u8; 3]) -> RgbImage {
    // ImageOps.contain
    let (w, h) = (image.width(), image.height());
    let im_ratio = f64::from(w) / f64::from(h);
    let dest_ratio = f64::from(size.0) / f64::from(size.1);
    let mut target = size;
    if im_ratio != dest_ratio {
        if im_ratio > dest_ratio {
            let new_h = py_round(f64::from(h) / f64::from(w) * f64::from(size.0)) as u32;
            if new_h != size.1 {
                target = (size.0, new_h);
            }
        } else {
            let new_w = py_round(f64::from(w) / f64::from(h) * f64::from(size.1)) as u32;
            if new_w != size.0 {
                target = (new_w, size.1);
            }
        }
    }
    let resized = if target.0.min(target.1) == 0 {
        RgbImage::new(target.0, target.1)
    } else {
        resize_rgb(image, target.0, target.1, Resample::Bicubic)
    };
    if resized.dimensions() == size {
        return resized;
    }
    let mut out = RgbImage::from_pixel(size.0, size.1, image::Rgb(color));
    let (x, y) = if resized.width() != size.0 {
        (
            py_round(f64::from(size.0 - resized.width()) * 0.5) as i64,
            0,
        )
    } else {
        (
            0,
            py_round(f64::from(size.1 - resized.height()) * 0.5) as i64,
        )
    };
    image::imageops::replace(&mut out, &resized, x, y);
    out
}

/// `make_tag_views(image, mode)`: the full composition (padded to 448², so
/// the encoder's center crop keeps it) plus the original and edge crops,
/// at most four views.
pub fn make_tag_views(image: &RgbImage, mode: PhotoViews) -> Vec<RgbImage> {
    if mode == PhotoViews::Center {
        return vec![image.clone()];
    }
    let (width, height) = image.dimensions();
    // image.resize((1, 1)) uses the BICUBIC default.
    let mean = resize_rgb(image, 1, 1, Resample::Bicubic);
    let full = pad(image, (448, 448), mean.get_pixel(0, 0).0);
    let ratio = f64::from(width.max(height)) / f64::from(width.min(height));
    if mode == PhotoViews::Full || ratio < 1.05 {
        return vec![full];
    }
    let mut views = vec![full, image.clone()];
    if ratio >= 1.25 {
        let edge = width.min(height);
        views.push(image::imageops::crop_imm(image, 0, 0, edge, edge).to_image());
        views.push(
            image::imageops::crop_imm(image, width - edge, height - edge, edge, edge).to_image(),
        );
    }
    views
}

/// A tag decision: `matched` when the score is finite and above the threshold.
#[derive(Debug, Clone, PartialEq)]
pub struct TagPrediction {
    pub score: f64,
    pub threshold: f64,
    pub source: String,
}

impl TagPrediction {
    pub fn matched(&self) -> bool {
        self.score.is_finite() && self.score > self.threshold
    }
}

/// One feedback row for CLIP threshold learning: `(Tag.name, accepted,
/// TaggingFeature.vectors)` of features with this detector's recipe, newest
/// feedback first (`LIMIT 4000`).
pub struct ClipFeedback {
    pub tag: String,
    pub accepted: bool,
    pub vectors: Array2<f32>,
}

/// One feedback row for RAM threshold learning: `(Tag.name, accepted,
/// TaggingFeature.ram_scores)` for this RAM signature, newest first.
pub struct RamFeedback {
    pub tag: String,
    pub accepted: bool,
    pub scores: Option<HashMap<String, f64>>,
}

/// `TagDetector` without its database access.
pub struct TagDetector {
    pub names: Vec<String>,
    names_by_key: HashMap<String, String>,
    pub matrix: Array2<f32>,
    pub recipe: String,
    pub signature: String,
    pub thresholds: Vec<f32>,
    pub ram: Option<RamTagger>,
    pub ram_thresholds: IndexMap<String, f64>,
    pub ram_labels: IndexMap<String, Vec<String>>,
    calibrated_clip: IndexMap<String, f64>,
    target_precision: f64,
}

impl TagDetector {
    /// `TagDetector.__init__` minus `_learn_thresholds` /
    /// `_learn_ram_thresholds` (call [`Self::learn_thresholds`] and
    /// [`Self::learn_ram_thresholds`] with the feedback rows when
    /// `tagging.learn_from_feedback`). `load_ram` runs only for the hybrid
    /// backend; a failure falls back to CLIP like Python.
    pub fn new(
        tags: &[String],
        settings: &TaggingSettings,
        clip_model_name: &str,
        encoder: &dyn TextEncoder,
        load_ram: impl FnOnce() -> Result<RamTagger, MlError>,
    ) -> Result<TagDetector, MlError> {
        Self::for_index(
            tags,
            settings,
            clip_model_name,
            clip_model_name,
            encoder,
            load_ram,
        )
    }

    /// Presets describe a model and preprocessing, while cached vectors,
    /// feedback and prediction sources belong to a specific index.
    pub fn for_index(
        tags: &[String],
        settings: &TaggingSettings,
        model_name: &str,
        recipe_model: &str,
        encoder: &dyn TextEncoder,
        load_ram: impl FnOnce() -> Result<RamTagger, MlError>,
    ) -> Result<TagDetector, MlError> {
        let names_by_key = tags.iter().map(|t| (t.to_lowercase(), t.clone())).collect();
        let vectors = build_tag_vector_map(tags, &settings.tag_descriptions, encoder)?;
        let matrix = if tags.is_empty() {
            Array2::zeros((0, 0))
        } else {
            let rows: Vec<_> = tags.iter().map(|t| vectors[t].view()).collect();
            ndarray::stack(Axis(0), &rows).map_err(|e| MlError::Model(e.to_string()))?
        };
        let recipe = feature_recipe(recipe_model, settings.photo_views);
        let signature = format!("{recipe}:prompts-v2");
        let model_signature = format!(
            "{}:prompts-v2",
            feature_recipe(model_name, settings.photo_views)
        );
        let mut thresholds = vec![settings.similarity_threshold as f32; tags.len()];
        let presets = clip_presets(&model_signature);
        let mut calibrated_clip = settings
            .calibrated_thresholds
            .get(&model_signature)
            .cloned()
            .unwrap_or_default();
        if signature != model_signature
            && let Some(local) = settings.calibrated_thresholds.get(&signature)
        {
            calibrated_clip.extend(local.clone());
        }
        let custom: BTreeSet<String> = settings
            .tag_descriptions
            .keys()
            .map(|k| k.to_lowercase())
            .collect();
        for (i, name) in tags.iter().enumerate() {
            let key = name.to_lowercase();
            if let Some(preset) = presets.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
                && !custom.contains(&key)
            {
                thresholds[i] = preset as f32;
            }
            if let Some(v) = calibrated_clip.get(&key) {
                thresholds[i] = *v as f32;
            }
        }
        let mut detector = TagDetector {
            names: tags.to_vec(),
            names_by_key,
            matrix,
            recipe,
            signature,
            thresholds,
            ram: None,
            ram_thresholds: IndexMap::new(),
            ram_labels: IndexMap::new(),
            calibrated_clip,
            target_precision: settings.target_precision,
        };
        if settings.backend == TaggingBackend::Hybrid {
            match load_ram() {
                Ok(ram) => detector.attach_ram(ram, tags, settings, &custom),
                Err(e) => tracing::error!("RAM++ could not be loaded; using CLIP tagging: {e}"),
            }
        }
        Ok(detector)
    }

    fn attach_ram(
        &mut self,
        ram: RamTagger,
        tags: &[String],
        settings: &TaggingSettings,
        custom: &BTreeSet<String>,
    ) {
        for tag in tags {
            let key = tag.to_lowercase();
            if custom.contains(&key) {
                self.ram_labels.insert(key, Vec::new());
                continue;
            }
            let mut aliases = vec![tag.clone()];
            aliases.extend(tag_descriptions(tag, &settings.tag_descriptions));
            aliases.extend(tag.split(" / ").map(|p| py_strip(p).to_owned()));
            let labels: BTreeSet<String> = aliases
                .iter()
                .map(|a| {
                    let lower = a.to_lowercase();
                    // re.sub(r"^(a|an) ", "", ...)
                    if let Some(rest) = lower.strip_prefix("a ") {
                        rest.to_owned()
                    } else if let Some(rest) = lower.strip_prefix("an ") {
                        rest.to_owned()
                    } else {
                        lower
                    }
                })
                .filter(|l| ram.index.contains_key(l))
                .collect();
            self.ram_labels.insert(key, labels.into_iter().collect());
        }
        let mut thresholds: IndexMap<String, f64> = ram_presets(&ram.signature)
            .iter()
            .map(|(k, v)| ((*k).to_owned(), *v))
            .collect();
        if let Some(calibrated) = settings.calibrated_thresholds.get(&ram.signature) {
            for (k, v) in calibrated {
                thresholds.insert(k.clone(), *v);
            }
        }
        self.ram_thresholds = thresholds;
        self.ram = Some(ram);
    }

    /// `_learn_thresholds`: fits each tag's CLIP cutoff on explicit feedback
    /// unless the user calibrated it.
    pub fn learn_thresholds(&mut self, rows: &[ClipFeedback]) {
        let mut samples: HashMap<&str, Vec<(&Array2<f32>, bool)>> = HashMap::new();
        for row in rows {
            samples
                .entry(row.tag.as_str())
                .or_default()
                .push((&row.vectors, row.accepted));
        }
        for i in 0..self.names.len() {
            let key = self.names[i].to_lowercase();
            if self.calibrated_clip.contains_key(&key) {
                continue;
            }
            let Some(examples) = samples.get(key.as_str()) else {
                continue;
            };
            let tag_row = self.matrix.slice(ndarray::s![i..i + 1, ..]);
            let scores: Vec<f64> = examples
                .iter()
                .map(|(v, _)| f64::from(aggregate_tag_scores(tag_row, v.view())[0]))
                .collect();
            let labels: Vec<bool> = examples.iter().map(|(_, a)| *a).collect();
            self.thresholds[i] = fit_tag_threshold(
                &scores,
                &labels,
                f64::from(self.thresholds[i]),
                self.target_precision,
                4,
            ) as f32;
        }
    }

    /// `_learn_ram_thresholds` (no-op without RAM).
    pub fn learn_ram_thresholds(&mut self, rows: &[RamFeedback], settings: &TaggingSettings) {
        let Some(ram) = &self.ram else { return };
        let mut examples: IndexMap<&str, Vec<(f64, bool)>> = IndexMap::new();
        for row in rows {
            let Some(aliases) = self.ram_labels.get(&row.tag) else {
                continue;
            };
            let Some(scores) = row.scores.as_ref().filter(|s| !s.is_empty()) else {
                continue;
            };
            let available: Vec<(f64, f64)> = aliases
                .iter()
                .filter_map(|l| {
                    scores
                        .get(l)
                        .map(|s| (*s, f64::from(ram.thresholds[ram.index[l]])))
                })
                .collect();
            if let Some((score, _)) = first_max_by_margin(&available) {
                examples
                    .entry(row.tag.as_str())
                    .or_default()
                    .push((score, row.accepted));
            }
        }
        let calibrated = settings.calibrated_thresholds.get(&ram.signature);
        let mut updates = Vec::new();
        for (name, values) in examples {
            if calibrated.is_some_and(|c| c.contains_key(name)) {
                continue;
            }
            let pos = values.iter().filter(|(_, a)| *a).count();
            if pos < 4 || values.len() - pos < 4 {
                continue;
            }
            let default = self.ram_thresholds.get(name).copied().unwrap_or_else(|| {
                let first = &self.ram_labels[name][0];
                f64::from(ram.thresholds[ram.index[first]])
            });
            let scores: Vec<f64> = values.iter().map(|(s, _)| *s).collect();
            let labels: Vec<bool> = values.iter().map(|(_, a)| *a).collect();
            updates.push((
                name.to_owned(),
                fit_tag_threshold(&scores, &labels, default, self.target_precision, 4),
            ));
        }
        for (name, t) in updates {
            self.ram_thresholds.insert(name, t);
        }
    }

    /// The CLIP half of `predict`: one prediction per tag from the media's
    /// tagging vectors (`get_tagging_vectors`), in tag order.
    pub fn predict_vectors(&self, vectors: ArrayView2<f32>) -> IndexMap<String, TagPrediction> {
        if self.names.is_empty() {
            return IndexMap::new();
        }
        let scores = aggregate_tag_scores(self.matrix.view(), vectors);
        self.names
            .iter()
            .zip(scores.iter())
            .zip(&self.thresholds)
            .map(|((name, score), threshold)| {
                (
                    name.clone(),
                    TagPrediction {
                        score: f64::from(*score),
                        threshold: f64::from(*threshold),
                        source: self.signature.clone(),
                    },
                )
            })
            .collect()
    }

    /// Every RAM label any tag uses, sorted (`_apply_ram`'s `labels`).
    pub fn ram_label_union(&self) -> Vec<String> {
        let labels: BTreeSet<&String> = self.ram_labels.values().flatten().collect();
        labels.into_iter().cloned().collect()
    }

    /// The scoring half of `_apply_ram`: replaces the predictions of tags
    /// with RAM labels by the best label's score (margin over its own
    /// threshold), using `cached` RAM scores (`TaggingFeature.ram_scores`
    /// merged with fresh [`RamTagger::predict`] results).
    pub fn apply_ram(
        &self,
        result: &mut IndexMap<String, TagPrediction>,
        cached: &HashMap<String, f64>,
    ) {
        let Some(ram) = &self.ram else { return };
        for (name, aliases) in &self.ram_labels {
            let candidates: Vec<(f64, f64)> = aliases
                .iter()
                .filter_map(|l| {
                    cached
                        .get(l)
                        .map(|s| (*s, f64::from(ram.thresholds[ram.index[l]])))
                })
                .collect();
            if let Some((score, threshold)) = first_max_by_margin(&candidates) {
                let threshold = self.ram_thresholds.get(name).copied().unwrap_or(threshold);
                if let Some(original) = self.names_by_key.get(name) {
                    result.insert(
                        original.clone(),
                        TagPrediction {
                            score,
                            threshold,
                            source: ram.signature.clone(),
                        },
                    );
                }
            }
        }
    }
}

/// `max(pairs, key=lambda p: p[0] - p[1])`: the first maximal pair.
fn first_max_by_margin(pairs: &[(f64, f64)]) -> Option<(f64, f64)> {
    let mut best: Option<(f64, f64)> = None;
    for &(s, t) in pairs {
        if best.is_none_or(|(bs, bt)| s - t > bs - bt) {
            best = Some((s, t));
        }
    }
    best
}

#[cfg(test)]
mod tests;
