//! RAM++ open-set tagger: `app/ram_onnx.py::RamTagger` (PLAN.md §5.4,
//! model M8).

pub mod models;

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use image::RgbImage;
use memmap2::Mmap;
use ndarray::{Array2, Array3, ArrayViewD, Axis, IxDyn};
use ndarray_npy::ViewNpyExt;
use ort::value::TensorRef;

use crate::MlError;
use crate::pillow::{Resample, resize_rgb};
use crate::session::{OnnxSession, SessionOptions, create_session_with};

pub use models::{
    ensure_ram_model_files, prepare_ram_model_in_background, ram_model_directory, ram_model_status,
    resolve_ram_model_path,
};

/// RAM++ input side.
pub const IMAGE_SIZE: u32 = 384;

pub struct RamTagger {
    pub path: PathBuf,
    pub directory: PathBuf,
    /// `ram_tag_list.txt`, casefolded.
    pub tags: Vec<String>,
    /// Per-tag thresholds (`ram_tag_list_threshold.txt`).
    pub thresholds: Vec<f32>,
    embeddings: Mmap,
    /// Shape after Python's optional reshape to `(n_tags, k, d)`.
    embedding_shape: Vec<usize>,
    session: OnnxSession,
    pub label_input_rank: usize,
    /// Casefolded tag → index (the last duplicate wins, as in the dict).
    pub index: HashMap<String, usize>,
    /// `ram++:<file name>:<file size>`, stored in `TaggingFeature.ram_model`.
    pub signature: String,
}

/// Python's `str.splitlines()` (without keepends).
pub fn py_splitlines(s: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut chars = s.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let is_break = matches!(
            c,
            '\n' | '\r'
                | '\u{b}'
                | '\u{c}'
                | '\u{1c}'
                | '\u{1d}'
                | '\u{1e}'
                | '\u{85}'
                | '\u{2028}'
                | '\u{2029}'
        );
        if is_break {
            lines.push(&s[start..i]);
            let mut end = i + c.len_utf8();
            if c == '\r'
                && let Some(&(j, '\n')) = chars.peek()
            {
                chars.next();
                end = j + 1;
            }
            start = end;
        }
    }
    if start < s.len() {
        lines.push(&s[start..]);
    }
    lines
}

/// Python's `str.casefold()`.
pub fn casefold(s: &str) -> String {
    caseless::default_case_fold_str(s)
}

fn read_text(path: &Path) -> Result<String, MlError> {
    std::fs::read_to_string(path).map_err(|source| MlError::Io {
        path: path.to_path_buf(),
        source,
    })
}

/// `np.loadtxt(path, dtype=np.float32)` for one value per line (`#`
/// comments and blank lines skipped).
fn load_thresholds(path: &Path) -> Result<Vec<f32>, MlError> {
    read_text(path)?
        .lines()
        .map(|line| line.split('#').next().unwrap_or("").trim())
        .filter(|line| !line.is_empty())
        .map(|line| {
            line.parse::<f64>()
                .map(|v| v as f32)
                .map_err(|e| MlError::Model(format!("{}: {line:?}: {e}", path.display())))
        })
        .collect()
}

impl RamTagger {
    pub fn new(model_path: &Path, prefer_gpu: bool) -> Result<RamTagger, MlError> {
        let directory = ram_model_directory(model_path);
        let tags: Vec<String> = py_splitlines(&read_text(&directory.join("ram_tag_list.txt"))?)
            .into_iter()
            .map(casefold)
            .collect();
        let thresholds = load_thresholds(&directory.join("ram_tag_list_threshold.txt"))?;
        let emb_path = directory.join("tag_embeddings.npy");
        let file = std::fs::File::open(&emb_path).map_err(|source| MlError::Io {
            path: emb_path.clone(),
            source,
        })?;
        // SAFETY: a read-only private mapping, as numpy's `mmap_mode="r"`;
        // the managed cache is only replaced by atomic renames, which don't
        // touch a mapped inode's data.
        #[allow(unsafe_code)]
        let embeddings = unsafe { Mmap::map(&file) }.map_err(|source| MlError::Io {
            path: emb_path.clone(),
            source,
        })?;
        let view = ArrayViewD::<f32>::view_npy(&embeddings[..])
            .map_err(|e| MlError::Model(format!("{}: {e}", emb_path.display())))?;
        let mut embedding_shape = view.shape().to_vec();
        if embedding_shape.len() == 2 && !tags.is_empty() && embedding_shape[0] % tags.len() == 0 {
            let d = embedding_shape[1];
            embedding_shape = vec![tags.len(), embedding_shape[0] / tags.len(), d];
        }
        let n_embeddings = embedding_shape.first().copied().unwrap_or(0);
        if tags.len() != thresholds.len() || tags.len() != n_embeddings {
            return Err(MlError::Model(
                "RAM label, embedding and threshold files do not agree".into(),
            ));
        }
        // `label_embed` carries the requested labels' rows: anything from
        // one row to all of them (TensorRT profile).
        let rows = embedding_shape[..embedding_shape.len().saturating_sub(1)]
            .iter()
            .product::<usize>()
            .max(1) as i64;
        let options = SessionOptions::default().with_dim(Some("label_embed"), 0, 1, rows);
        let session = create_session_with(model_path, prefer_gpu, &options)?;
        let label_input_rank = session
            .inputs()
            .into_iter()
            .find(|i| i.name == "label_embed")
            .map(|i| i.shape.len())
            .ok_or_else(|| MlError::Model("RAM model without a label_embed input".into()))?;
        let index = tags
            .iter()
            .enumerate()
            .map(|(i, t)| (casefold(t), i))
            .collect();
        let size = std::fs::metadata(model_path)
            .map_err(|source| MlError::Io {
                path: model_path.to_path_buf(),
                source,
            })?
            .len();
        let name = model_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        Ok(RamTagger {
            path: model_path.to_path_buf(),
            directory,
            tags,
            thresholds,
            embeddings,
            embedding_shape,
            session,
            label_input_rank,
            index,
            signature: format!("ram++:{name}:{size}"),
        })
    }

    /// `predict(image, labels)`: scores of the known `labels` (casefolded
    /// names), in request order, duplicates once.
    pub fn predict(
        &mut self,
        image: &RgbImage,
        labels: &[&str],
    ) -> Result<Vec<(String, f32)>, MlError> {
        let indexes: Vec<usize> = labels
            .iter()
            .filter_map(|l| self.index.get(*l).copied())
            .collect();
        if indexes.is_empty() {
            return Ok(Vec::new());
        }
        let rgb = resize_rgb(image, IMAGE_SIZE, IMAGE_SIZE, Resample::Bilinear);
        let side = IMAGE_SIZE as usize;
        let mut pixels = ndarray::Array4::<f32>::zeros((1, 3, side, side));
        for (x, y, px) in rgb.enumerate_pixels() {
            for c in 0..3 {
                pixels[[0, c, y as usize, x as usize]] = f32::from(px[c]) / 255.0;
            }
        }
        let view = ArrayViewD::<f32>::view_npy(&self.embeddings[..])
            .map_err(|e| MlError::Model(format!("tag_embeddings.npy: {e}")))?;
        let rows = view
            .into_shape_with_order(IxDyn(&self.embedding_shape))
            .map_err(|e| MlError::Model(e.to_string()))?;
        let selected = rows.select(Axis(0), &indexes);
        let d = *self.embedding_shape.last().unwrap_or(&0);
        let flat: Vec<f32> = selected.iter().copied().collect();
        let scores = if self.label_input_rank == 2 || selected.ndim() == 2 {
            let label_embed = Array2::from_shape_vec((flat.len() / d.max(1), d), flat)
                .map_err(|e| MlError::Model(e.to_string()))?;
            self.run(&pixels, TensorRef::from_array_view(&label_embed)?)?
        } else {
            let k = selected.shape()[1];
            let label_embed = Array3::from_shape_vec((indexes.len(), k, d), flat)
                .map_err(|e| MlError::Model(e.to_string()))?;
            self.run(&pixels, TensorRef::from_array_view(&label_embed)?)?
        };
        if scores.len() != indexes.len() {
            return Err(MlError::Model(
                "RAM output count does not match the requested labels".into(),
            ));
        }
        if !scores.iter().all(|s| s.is_finite()) {
            return Err(MlError::Model("RAM returned non-finite scores".into()));
        }
        let mut out: Vec<(String, f32)> = Vec::with_capacity(indexes.len());
        let mut seen = HashMap::new();
        for (&i, &score) in indexes.iter().zip(&scores) {
            match seen.get(&i) {
                Some(&pos) => out[pos] = (self.tags[i].clone(), score),
                None => {
                    seen.insert(i, out.len());
                    out.push((self.tags[i].clone(), score));
                }
            }
        }
        Ok(out)
    }

    fn run(
        &mut self,
        pixels: &ndarray::Array4<f32>,
        label_embed: TensorRef<'_, f32>,
    ) -> Result<Vec<f32>, MlError> {
        let outputs = self.session.session.run(ort::inputs![
            "pixel_values" => TensorRef::from_array_view(pixels)?,
            "label_embed" => label_embed,
        ])?;
        let (shape, data) = outputs["tag_scores"].try_extract_tensor::<f32>()?;
        // `[0][0]`: the first image's row.
        let width = shape.last().copied().unwrap_or(0).max(0) as usize;
        Ok(data[..width.min(data.len())].to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splitlines_and_casefold_follow_python() {
        assert_eq!(
            py_splitlines("a\nb\r\nc\rd\u{2028}e\n"),
            ["a", "b", "c", "d", "e"]
        );
        assert_eq!(py_splitlines("a\n\nb"), ["a", "", "b"]);
        assert!(py_splitlines("").is_empty());
        assert_eq!(casefold("Straße ΣΑΣ"), "strasse σασ");
    }
}
