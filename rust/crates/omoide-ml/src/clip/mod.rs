//! OpenCLIP inference on ONNX Runtime: a port of `app/clip_onnx.py`
//! (PLAN.md §5.2, models M1–M4).
//!
//! The exports come from Immich's Hugging Face repositories
//! (`visual/model.onnx`, `textual/model.onnx`, tokenizer and preprocessing
//! configs); embeddings stay compatible with the Python app's.

mod html5_entities;
pub mod text;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use image::RgbImage;
use ndarray::{Array2, Array3, Array4, ArrayView2, Axis, s};
use omoide_config::ClipModel;
use ort::value::{TensorElementType, TensorRef};
use tokenizers::{
    PaddingDirection, PaddingParams, PaddingStrategy, Tokenizer, TruncationDirection,
    TruncationParams, TruncationStrategy,
};

use crate::MlError;
use crate::download::{download_file, get_json, run_parallel};
use crate::pillow::{Resample, resize_rgb};
use crate::session::{OnnxSession, TensorMeta, create_session};

pub const HF_BASE_URL: &str = "https://huggingface.co";

pub const REQUIRED_FILES: [&str; 6] = [
    "config.json",
    "visual/model.onnx",
    "visual/preprocess_cfg.json",
    "textual/model.onnx",
    "textual/tokenizer.json",
    "textual/tokenizer_config.json",
];
/// Exports for other runtimes/hardware stored in the same repos.
const SKIPPED_PATH_PARTS: [&str; 3] = ["rknpu", "armnn", "fp16"];
/// Written once every file of a model is present, so later starts skip the
/// (network) file listing.
const COMPLETE_MARKER: &str = ".complete";

/// `<models_dir>/clip/<repo name>`.
pub fn model_dir(hf_repo: &str, models_dir: &Path) -> PathBuf {
    models_dir
        .join("clip")
        .join(hf_repo.rsplit('/').next().unwrap_or(hf_repo))
}

/// `_list_model_files(hf_repo)`: every file of the ONNX export, including
/// external weight files (ViT-H-14 keeps hundreds next to `model.onnx`).
pub fn list_model_files(hf_repo: &str) -> Result<Vec<String>, MlError> {
    list_files(hf_repo, None)
}

fn list_files(hf_repo: &str, revision: Option<&str>) -> Result<Vec<String>, MlError> {
    let revision_url = revision
        .map(|rev| format!("/revision/{rev}"))
        .unwrap_or_default();
    let listing = get_json(&format!("{HF_BASE_URL}/api/models/{hf_repo}{revision_url}"))?;
    let mut files: Vec<String> = listing
        .get("siblings")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|s| s.get("rfilename").and_then(serde_json::Value::as_str))
        .filter(|name| {
            let parts: Vec<&str> = name.split('/').collect();
            matches!(parts[0], "visual" | "textual")
                && !parts.iter().any(|p| SKIPPED_PATH_PARTS.contains(p))
                && (revision.is_none() || !name.ends_with(".armnn"))
        })
        .map(str::to_owned)
        .chain(REQUIRED_FILES.iter().map(|s| (*s).to_owned()))
        .collect();
    files.sort();
    files.dedup();
    Ok(files)
}

/// `ensure_model_files(hf_repo, models_dir)`: downloads the export unless it
/// is cached (8 files in parallel), then writes the `.complete` marker.
pub fn ensure_model_files(hf_repo: &str, models_dir: &Path) -> Result<PathBuf, MlError> {
    ensure_export(hf_repo, None, model_dir(hf_repo, models_dir))
}

pub fn index_model_dir(model: ClipModel, models_dir: &Path) -> PathBuf {
    model_dir(model.hf_repo(), models_dir).join(model.hf_revision())
}

pub fn index_model_cached(model: ClipModel, models_dir: &Path) -> bool {
    export_cached(&index_model_dir(model, models_dir))
}

fn export_cached(dir: &Path) -> bool {
    dir.join(COMPLETE_MARKER).is_file()
        && REQUIRED_FILES.iter().all(|file| dir.join(file).is_file())
}

fn ensure_export(hf_repo: &str, revision: Option<&str>, dir: PathBuf) -> Result<PathBuf, MlError> {
    if export_cached(&dir) {
        return Ok(dir);
    }
    let missing: Vec<String> = list_files(hf_repo, revision)?
        .into_iter()
        .filter(|rel| !dir.join(rel).exists())
        .collect();
    if !missing.is_empty() {
        let revision = revision.unwrap_or("main");
        tracing::info!(
            "Downloading {} CLIP model files for {hf_repo}",
            missing.len()
        );
        run_parallel(&missing, 8, |rel| {
            download_file(
                &format!("{HF_BASE_URL}/{hf_repo}/resolve/{revision}/{rel}"),
                &dir.join(rel),
            )
        })?;
    }
    let marker = dir.join(COMPLETE_MARKER);
    std::fs::create_dir_all(&dir)
        .and_then(|()| {
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&marker)
        })
        .map_err(|source| MlError::Io {
            path: marker,
            source,
        })?;
    Ok(dir)
}

fn read_json(path: &Path) -> Result<serde_json::Value, MlError> {
    let text = std::fs::read_to_string(path).map_err(|source| MlError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    serde_json::from_str(&text).map_err(|e| MlError::Model(format!("{}: {e}", path.display())))
}

/// `_normalize`: L2-normalizes each row (norm floored at 1e-12), the norm
/// summed like `np.linalg.norm` (a sequential sum differs in the last bits
/// and moves search distances, §16 F151).
pub fn normalize_rows(mut features: Array2<f32>) -> Array2<f32> {
    for mut row in features.rows_mut() {
        let squares: Vec<f32> = row.iter().map(|x| x * x).collect();
        let norm = crate::cv::np_pairwise_sum_f32(&squares).sqrt().max(1e-12);
        row.mapv_inplace(|x| x / norm);
    }
    features
}

/// `ClipEncoder`: both towers, tokenizer and preprocessing of one model.
pub struct ClipEncoder {
    pub embedding_size: usize,
    image_size: u32,
    resample: Resample,
    mean: [f32; 3],
    std: [f32; 3],
    is_hf_text: bool,
    tokenizer: Tokenizer,
    visual: Mutex<OnnxSession>,
    textual: Mutex<OnnxSession>,
    visual_input: TensorMeta,
    textual_input: TensorMeta,
}

fn f32_triplet(v: &serde_json::Value, key: &str) -> Result<[f32; 3], MlError> {
    let arr = v.get(key).and_then(serde_json::Value::as_array);
    match arr.map(|a| {
        a.iter()
            .filter_map(serde_json::Value::as_f64)
            .collect::<Vec<_>>()
    }) {
        Some(vals) if vals.len() == 3 => Ok([vals[0] as f32, vals[1] as f32, vals[2] as f32]),
        _ => Err(MlError::Model(format!("preprocess_cfg.json: bad `{key}`"))),
    }
}

impl ClipEncoder {
    pub fn new(model_dir: &Path, prefer_gpu: bool) -> Result<ClipEncoder, MlError> {
        let config = read_json(&model_dir.join("config.json"))?;
        let pre = read_json(&model_dir.join("visual").join("preprocess_cfg.json"))?;
        let tokenizer_cfg = read_json(&model_dir.join("textual").join("tokenizer_config.json"))?;

        let embedding_size = config
            .get("embed_dim")
            .and_then(serde_json::Value::as_u64)
            .ok_or_else(|| MlError::Model("config.json: no embed_dim".into()))?
            as usize;
        let image_size = pre
            .get("size")
            .and_then(|s| s.get(0))
            .and_then(serde_json::Value::as_u64)
            .ok_or_else(|| MlError::Model("preprocess_cfg.json: no size".into()))?
            as u32;
        let interpolation = pre
            .get("interpolation")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("bicubic");
        let resample = Resample::from_name(interpolation)
            .ok_or_else(|| MlError::Model(format!("unknown interpolation {interpolation:?}")))?;
        let mean = f32_triplet(&pre, "mean")?;
        let std = f32_triplet(&pre, "std")?;

        let empty = serde_json::Map::new();
        let text_cfg = config
            .get("text_cfg")
            .and_then(serde_json::Value::as_object)
            .unwrap_or(&empty);
        let context_length = text_cfg
            .get("context_length")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(77) as usize;
        // HF text towers (XLM-RoBERTa) derive their attention mask from the
        // tokenizer's pad id; OpenAI-style towers are padded with zeros and
        // expect lowercased input, like open_clip's SimpleTokenizer.
        let is_hf_text = text_cfg.contains_key("hf_tokenizer_name");
        let tokenizer_path = model_dir.join("textual").join("tokenizer.json");
        let mut tokenizer = Tokenizer::from_file(&tokenizer_path)
            .map_err(|e| MlError::Model(format!("{}: {e}", tokenizer_path.display())))?;
        let pad_token = tokenizer_cfg
            .get("pad_token")
            .and_then(serde_json::Value::as_str);
        let pad_id = match pad_token {
            Some(token) if is_hf_text => tokenizer.token_to_id(token).unwrap_or(0),
            _ => 0,
        };
        tokenizer
            .with_truncation(Some(TruncationParams {
                max_length: context_length,
                strategy: TruncationStrategy::LongestFirst,
                stride: 0,
                direction: TruncationDirection::Right,
            }))
            .map_err(|e| MlError::Model(format!("tokenizer truncation: {e}")))?;
        tokenizer.with_padding(Some(PaddingParams {
            strategy: PaddingStrategy::Fixed(context_length),
            direction: PaddingDirection::Right,
            pad_to_multiple_of: None,
            pad_id,
            pad_type_id: 0,
            pad_token: pad_token.unwrap_or("").to_owned(),
        }));

        let visual = create_session(&model_dir.join("visual").join("model.onnx"), prefer_gpu)?;
        let textual = create_session(&model_dir.join("textual").join("model.onnx"), prefer_gpu)?;
        let missing_input = || MlError::Model("model without inputs".into());
        let visual_input = visual.input_meta().ok_or_else(missing_input)?;
        let textual_input = textual.input_meta().ok_or_else(missing_input)?;
        Ok(ClipEncoder {
            embedding_size,
            image_size,
            resample,
            mean,
            std,
            is_hf_text,
            tokenizer,
            visual: Mutex::new(visual),
            textual: Mutex::new(textual),
            visual_input,
            textual_input,
        })
    }

    pub fn image_size(&self) -> u32 {
        self.image_size
    }

    pub fn is_hf_text(&self) -> bool {
        self.is_hf_text
    }

    /// `preprocess`: resize the shortest side to `image_size` (Pillow
    /// resampling), center-crop, normalize to CHW float32.
    pub fn preprocess(&self, image: &RgbImage) -> Array3<f32> {
        let size = self.image_size;
        let (width, height) = image.dimensions();
        let (new_w, new_h) = if width <= height {
            (
                size,
                (f64::from(size) * f64::from(height) / f64::from(width)) as u32,
            )
        } else {
            (
                (f64::from(size) * f64::from(width) / f64::from(height)) as u32,
                size,
            )
        };
        let resized = resize_rgb(image, new_w, new_h, self.resample);
        // Python `round` = half to even.
        let left = ((f64::from(new_w) - f64::from(size)) / 2.0).round_ties_even() as i64;
        let top = ((f64::from(new_h) - f64::from(size)) / 2.0).round_ties_even() as i64;
        let side = size as usize;
        let mut out = Array3::<f32>::zeros((3, side, side));
        for y in 0..side {
            for x in 0..side {
                let (sx, sy) = (x as i64 + left, y as i64 + top);
                // Pillow's crop pads outside pixels with zeros.
                let px = if sx >= 0 && sy >= 0 && (sx as u32) < new_w && (sy as u32) < new_h {
                    resized.get_pixel(sx as u32, sy as u32).0
                } else {
                    [0, 0, 0]
                };
                for c in 0..3 {
                    let v = f32::from(px[c]) / 255.0;
                    out[[c, y, x]] = (v - self.mean[c]) / self.std[c];
                }
            }
        }
        out
    }

    /// `_run`: exports with a fixed batch dimension of 1 run item by item.
    fn run_f32(
        session: &Mutex<OnnxSession>,
        meta: &TensorMeta,
        batch: &Array4<f32>,
    ) -> Result<Array2<f32>, MlError> {
        let mut session = session.lock().unwrap_or_else(|e| e.into_inner());
        let n = batch.shape()[0];
        if meta.shape.first() == Some(&1) && n > 1 {
            let mut rows = Vec::with_capacity(n);
            for i in 0..n {
                let item = batch.slice(s![i..i + 1, .., .., ..]).to_owned();
                rows.push(Self::infer(
                    &mut session,
                    &meta.name,
                    TensorRef::from_array_view(&item)?,
                )?);
            }
            return concat(rows);
        }
        Self::infer(&mut session, &meta.name, TensorRef::from_array_view(batch)?)
    }

    fn run_tokens<T: ort::value::PrimitiveTensorElementType + Copy + std::fmt::Debug + 'static>(
        session: &Mutex<OnnxSession>,
        meta: &TensorMeta,
        tokens: &Array2<T>,
    ) -> Result<Array2<f32>, MlError> {
        let mut session = session.lock().unwrap_or_else(|e| e.into_inner());
        let n = tokens.shape()[0];
        if meta.shape.first() == Some(&1) && n > 1 {
            let mut rows = Vec::with_capacity(n);
            for i in 0..n {
                let item = tokens.slice(s![i..i + 1, ..]).to_owned();
                rows.push(Self::infer(
                    &mut session,
                    &meta.name,
                    TensorRef::from_array_view(&item)?,
                )?);
            }
            return concat(rows);
        }
        Self::infer(
            &mut session,
            &meta.name,
            TensorRef::from_array_view(tokens)?,
        )
    }

    fn infer<T: ort::value::PrimitiveTensorElementType + std::fmt::Debug>(
        session: &mut OnnxSession,
        name: &str,
        input: TensorRef<'_, T>,
    ) -> Result<Array2<f32>, MlError> {
        let outputs = session.session.run(ort::inputs![name => input])?;
        let (shape, data) = outputs[0].try_extract_tensor::<f32>()?;
        if shape.len() != 2 {
            return Err(MlError::Model(format!(
                "expected a 2-d output, got {shape:?}"
            )));
        }
        Array2::from_shape_vec((shape[0] as usize, shape[1] as usize), data.to_vec())
            .map_err(|e| MlError::Model(e.to_string()))
    }

    /// `encode_pixels`: embeds an (N, 3, H, W) batch from [`Self::preprocess`].
    pub fn encode_pixels(&self, pixels: &Array4<f32>) -> Result<Array2<f32>, MlError> {
        Ok(normalize_rows(Self::run_f32(
            &self.visual,
            &self.visual_input,
            pixels,
        )?))
    }

    pub fn encode_images(&self, images: &[RgbImage]) -> Result<Array2<f32>, MlError> {
        let side = self.image_size as usize;
        let mut batch = Array4::<f32>::zeros((images.len(), 3, side, side));
        for (i, image) in images.iter().enumerate() {
            batch
                .index_axis_mut(Axis(0), i)
                .assign(&self.preprocess(image));
        }
        self.encode_pixels(&batch)
    }

    /// Cleaned (and for OpenAI-style towers lowercased) texts.
    pub fn clean_texts(&self, texts: &[&str]) -> Vec<String> {
        texts
            .iter()
            .map(|t| {
                let cleaned = text::clean_text(t);
                if self.is_hf_text {
                    cleaned
                } else {
                    cleaned.to_lowercase()
                }
            })
            .collect()
    }

    /// Token ids, padded/truncated to the context length.
    pub fn tokenize(&self, texts: &[&str]) -> Result<Vec<Vec<u32>>, MlError> {
        let encodings = self
            .tokenizer
            .encode_batch(self.clean_texts(texts), true)
            .map_err(|e| MlError::Model(format!("tokenize: {e}")))?;
        Ok(encodings
            .into_iter()
            .map(|e| e.get_ids().to_vec())
            .collect())
    }

    pub fn encode_texts(&self, texts: &[&str]) -> Result<Array2<f32>, MlError> {
        let ids = self.tokenize(texts)?;
        let width = ids.first().map_or(0, Vec::len);
        let flat: Vec<u32> = ids.into_iter().flatten().collect();
        let n = flat.len().checked_div(width).unwrap_or(0);
        let features = if self.textual_input.elem_type == Some(TensorElementType::Int64) {
            let tokens =
                Array2::from_shape_vec((n, width), flat.iter().map(|&t| i64::from(t)).collect())
                    .map_err(|e| MlError::Model(e.to_string()))?;
            Self::run_tokens(&self.textual, &self.textual_input, &tokens)?
        } else {
            // np.int32 cast of the ids, as in Python.
            let tokens =
                Array2::from_shape_vec((n, width), flat.iter().map(|&t| t as i32).collect())
                    .map_err(|e| MlError::Model(e.to_string()))?;
            Self::run_tokens(&self.textual, &self.textual_input, &tokens)?
        };
        Ok(normalize_rows(features))
    }
}

fn concat(rows: Vec<Array2<f32>>) -> Result<Array2<f32>, MlError> {
    let views: Vec<ArrayView2<'_, f32>> = rows.iter().map(|r| r.view()).collect();
    ndarray::concatenate(Axis(0), &views).map_err(|e| MlError::Model(e.to_string()))
}

type EncoderKey = (String, Option<&'static str>, PathBuf, bool);
static SHARED: Mutex<Option<(EncoderKey, Arc<ClipEncoder>)>> = Mutex::new(None);

/// `get_clip_encoder()`: the shared encoder for the configured model, loaded
/// (and downloaded) on first use. The caller passes the settings
/// (`ai.clip_model.hf_repo`, `general.models_dir`, `processors.prefer_gpu`).
pub fn get_clip_encoder(
    hf_repo: &str,
    models_dir: &Path,
    prefer_gpu: bool,
) -> Result<Arc<ClipEncoder>, MlError> {
    get_encoder(hf_repo, None, model_dir(hf_repo, models_dir), prefer_gpu)
}

/// Gets the pinned encoder used by a registered index or the legacy harness.
pub fn get_index_encoder(
    model: ClipModel,
    models_dir: &Path,
    prefer_gpu: bool,
    registered: bool,
) -> Result<Arc<ClipEncoder>, MlError> {
    if !registered {
        return get_clip_encoder(model.hf_repo(), models_dir, prefer_gpu);
    }
    let encoder = get_encoder(
        model.hf_repo(),
        Some(model.hf_revision()),
        index_model_dir(model, models_dir),
        prefer_gpu,
    )?;
    if encoder.embedding_size != model.embedding_size() {
        return Err(MlError::Model(
            "CLIP export dimension does not match the index".into(),
        ));
    }
    Ok(encoder)
}

fn get_encoder(
    hf_repo: &str,
    revision: Option<&'static str>,
    dir: PathBuf,
    prefer_gpu: bool,
) -> Result<Arc<ClipEncoder>, MlError> {
    use std::collections::HashMap;
    type LoadState = Mutex<Option<Arc<ClipEncoder>>>;
    type Slot = Arc<LoadState>;
    static LOADERS: std::sync::LazyLock<Mutex<HashMap<EncoderKey, std::sync::Weak<LoadState>>>> =
        std::sync::LazyLock::new(Default::default);
    let key = (hf_repo.to_owned(), revision, dir.clone(), prefer_gpu);
    if let Some((loaded, encoder)) = SHARED.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
        && *loaded == key
    {
        return Ok(Arc::clone(encoder));
    }
    let loader: Slot = {
        let mut loaders = LOADERS.lock().unwrap_or_else(|e| e.into_inner());
        loaders.retain(|_, weak| weak.strong_count() > 0);
        if let Some(existing) = loaders.get(&key).and_then(std::sync::Weak::upgrade) {
            existing
        } else {
            let slot = Arc::new(Mutex::new(None));
            loaders.insert(key.clone(), Arc::downgrade(&slot));
            slot
        }
    };
    let mut loading = loader.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(encoder) = loading.as_ref() {
        return Ok(Arc::clone(encoder));
    }
    // Recheck after joining the key-specific loader. Other models can load independently.
    let cached = SHARED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .filter(|(loaded, _)| *loaded == key)
        .map(|(_, encoder)| Arc::clone(encoder));
    let encoder = match cached {
        Some(encoder) => encoder,
        None => {
            tracing::info!("Loading CLIP encoder for {hf_repo}");
            let dir = ensure_export(hf_repo, revision, dir)?;
            Arc::new(ClipEncoder::new(&dir, prefer_gpu)?)
        }
    };
    *loading = Some(Arc::clone(&encoder));
    *SHARED.lock().unwrap_or_else(|e| e.into_inner()) = Some((key, Arc::clone(&encoder)));
    Ok(encoder)
}

/// `reset_clip_encoder()`: the next use loads the configured model.
pub fn reset_clip_encoder() {
    *SHARED.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

#[cfg(test)]
mod tests {

    /// The squared norms NumPy computes for `((i*37) % 101 - 50) / 7.3` in
    /// float32 (`np.add.reduce(v*v, axis=-1)`, bit patterns).
    #[test]
    fn row_norms_sum_like_numpy() {
        for (n, bits) in [
            (5, 1119235146u32),
            (77, 1151051565),
            (512, 1174390068),
            (768, 1178590134),
        ] {
            let v: Vec<f32> = (0..n)
                .map(|i| ((((i * 37) % 101) as f64 - 50.0) / 7.3) as f32)
                .collect();
            let squares: Vec<f32> = v.iter().map(|x| x * x).collect();
            assert_eq!(
                crate::cv::np_pairwise_sum_f32(&squares).to_bits(),
                bits,
                "{n}"
            );
        }
    }
}
