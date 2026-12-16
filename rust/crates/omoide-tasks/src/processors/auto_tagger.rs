//! `app/processors/auto_tagger.py` with `TagDetector.predict`,
//! `get_tagging_vectors` (`app/tagging_features.py`) and
//! `apply_tag_predictions` / `sync_sidecar`.

use crate::processor::{Context, MediaProcessor, ProcessorError, Scenes};
use crate::session::Session;
use chrono::{Local, TimeZone};
use indexmap::IndexMap;
use ndarray::Array2;
use omoide_config::PhotoViews;
use omoide_db::clip_index::{self, Index};
use omoide_db::repo::embeddings;
use omoide_db::repo::media::MediaRow;
use omoide_db::repo::parse_sa_datetime;
use omoide_db::repo::tagging::{self as repo, TaggingFeature};
use omoide_media::frames::load_photo_scene;
use omoide_media::pyfmt::py_json_dumps;
use omoide_ml::clip::{ClipEncoder, get_index_encoder};
use omoide_ml::ram::{RamTagger, resolve_ram_model_path};
use omoide_ml::tagging::{
    ClipFeedback, DEFAULT_TAGS, RamFeedback, TagDetector, TagPrediction, feature_recipe,
    make_tag_views, sanitize_custom_tag_list,
};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::UNIX_EPOCH;

#[derive(Default)]
pub struct AutoTagger {
    active: bool,
    index: Option<Index>,
    detector: Option<TagDetector>,
    clip: Option<Arc<ClipEncoder>>,
}

/// The tag list of `load_model`: defaults, configured custom tags and the
/// `CUSTOM_TAGS` environment variable, sanitized.
pub fn configured_tags(ctx: &Context) -> Vec<String> {
    let t = &ctx.settings.tagging;
    let mut tags: Vec<String> = if t.use_default_tags {
        DEFAULT_TAGS.iter().map(|s| (*s).to_owned()).collect()
    } else {
        Vec::new()
    };
    tags.extend(t.custom_tags.iter().cloned());
    tags.extend(
        std::env::var("CUSTOM_TAGS")
            .unwrap_or_default()
            .split(',')
            .map(str::to_owned),
    );
    sanitize_custom_tag_list(&tags)
}

/// `np.frombuffer(blob, dtype=np.float32).reshape(-1, dimension)`.
fn vectors_from_blob(blob: &[u8], dimension: i64) -> Result<Array2<f32>, ProcessorError> {
    let values: Vec<f32> = blob
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect();
    let dim = usize::try_from(dimension).unwrap_or(0);
    if dim == 0 || !blob.len().is_multiple_of(4) || !values.len().is_multiple_of(dim) {
        return Err(ProcessorError::Other(format!(
            "cannot reshape array of size {} into shape (-1, {dimension})",
            blob.len() / 4
        )));
    }
    Array2::from_shape_vec((values.len() / dim, dim), values)
        .map_err(|e| ProcessorError::Other(e.to_string()))
}

fn vectors_to_blob(v: &Array2<f32>) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

fn valid(v: &Option<Vec<f32>>) -> Option<&Vec<f32>> {
    v.as_ref()
        .filter(|v| !v.is_empty() && v.iter().all(|x| x.is_finite()))
}

/// `stored_vectors(media_id, session, video)`.
fn stored_vectors(
    s: &mut Session,
    index: Index,
    media_id: i64,
    video: bool,
) -> Result<Option<Array2<f32>>, ProcessorError> {
    if video {
        let rows = s.run(move |c| {
            Box::pin(async move { embeddings::scene_embeddings_of_media(c, index, media_id).await })
        })?;
        let good: Vec<&Vec<f32>> = rows.iter().filter_map(valid).collect();
        // np.stack needs equal lengths; mixed dimensions raise in Python.
        if let Some(first) = good.first() {
            let dim = first.len();
            if good.iter().any(|v| v.len() != dim) {
                return Err(ProcessorError::Other(
                    "all input arrays must have the same shape".into(),
                ));
            }
            let flat: Vec<f32> = good.iter().flat_map(|v| v.iter().copied()).collect();
            return Ok(Some(
                Array2::from_shape_vec((good.len(), dim), flat)
                    .map_err(|e| ProcessorError::Other(e.to_string()))?,
            ));
        }
    }
    let row = s.run(move |c| {
        Box::pin(async move { embeddings::media_embedding(c, index, media_id).await })
    })?;
    Ok(row
        .flatten()
        .filter(|v| valid(&Some(v.clone())).is_some())
        .map(|v| {
            let n = v.len();
            Array2::from_shape_vec((1, n), v).expect("row vector")
        }))
}

/// `(st_mtime_ns, st_size)`.
fn stat(path: &Path) -> std::io::Result<(i64, i64)> {
    let meta = std::fs::metadata(path)?;
    let modified = meta.modified()?;
    let ns = match modified.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_nanos() as i64,
        Err(e) => -(e.duration().as_nanos() as i64),
    };
    Ok((ns, meta.len() as i64))
}

/// `naive_local_datetime.timestamp()`.
fn local_timestamp(text: &str) -> Option<f64> {
    let dt = parse_sa_datetime(text)?;
    let local = Local.from_local_datetime(&dt).earliest()?;
    Some(local.timestamp() as f64 + f64::from(local.timestamp_subsec_micros()) / 1e6)
}

/// The tagging features of a photo or video, plus the media's
/// `TaggingFeature` row as stored after the call (`None` when none exists).
struct Features {
    vectors: Option<Array2<f32>>,
    cache: Option<TaggingFeature>,
}

impl AutoTagger {
    fn bind_index(&mut self, ctx: &Context, s: &mut Session) -> Result<(), ProcessorError> {
        let model = ctx.settings.ai.clip_model;
        let index = s
            .run(|c| Box::pin(clip_index::active(c, model)))?
            .map(|(i, _)| i);
        if self.index != index {
            self.index = index;
            self.clip = None;
        }
        Ok(())
    }

    fn index(&self) -> Result<Index, ProcessorError> {
        self.index
            .ok_or_else(|| ProcessorError::Other(clip_index::NO_ACTIVE_INDEX.into()))
    }

    fn recipe_model(&self) -> Result<String, ProcessorError> {
        let index = self.index()?;
        let name = index.model.model_name();
        Ok(if index.id() == 0 {
            name.into()
        } else {
            format!("{name}/{}", index.id())
        })
    }

    fn encoder(&mut self, ctx: &Context) -> Result<Arc<ClipEncoder>, ProcessorError> {
        if let Some(clip) = &self.clip {
            return Ok(Arc::clone(clip));
        }
        let st = &ctx.settings;
        let index = self.index()?;
        let clip = get_index_encoder(
            index.model,
            &ctx.models_dir(),
            st.processors.prefer_gpu,
            index.id() != 0,
        )?;
        self.clip = Some(Arc::clone(&clip));
        Ok(clip)
    }

    /// `get_tagging_vectors(media, session, encoder, scenes)`.
    fn tagging_vectors(
        &mut self,
        ctx: &Context,
        media: &MediaRow,
        s: &mut Session,
        scenes: &Scenes,
    ) -> Result<Features, ProcessorError> {
        let id = media.id;
        let index = self.index()?;
        if media.duration.is_some() {
            // Scene embeddings already exist; no need to re-decode the video.
            let vectors = stored_vectors(s, index, id, true)?;
            let cache = s.run(move |c| Box::pin(async move { repo::feature(c, id).await }))?;
            return Ok(Features { vectors, cache });
        }
        let path = Path::new(&media.path);
        let Ok((mtime_ns, size)) = stat(path) else {
            let vectors = stored_vectors(s, index, id, false)?;
            let cache = s.run(move |c| Box::pin(async move { repo::feature(c, id).await }))?;
            return Ok(Features { vectors, cache });
        };
        let st = &ctx.settings;
        let mode = st.tagging.photo_views;
        let recipe = feature_recipe(&self.recipe_model()?, mode);
        let cached = s.run(move |c| Box::pin(async move { repo::feature(c, id).await }))?;
        let changed_file = cached
            .as_ref()
            .is_some_and(|f| f.source_mtime_ns != mtime_ns || f.source_size != size);
        if let Some(f) = &cached
            && f.recipe == recipe
            && !changed_file
        {
            let vectors = vectors_from_blob(&f.vectors, f.dimension)?;
            return Ok(Features {
                vectors: Some(vectors),
                cache: cached,
            });
        }
        // Center mode is the exact search view, so reuse an existing
        // embedding even after switching indexes or changing the crop mode.
        let mut vectors = None;
        if mode == PhotoViews::Center
            && !changed_file
            && local_timestamp(&media.inserted_at)
                .is_some_and(|ts| mtime_ns as f64 / 1e9 <= ts + 1.0)
            && let Some(stored) = stored_vectors(s, index, id, false)?
            && stored.ncols() == index.model.embedding_size()
        {
            vectors = Some(stored);
        }
        let vectors = match vectors {
            Some(v) => v,
            None => {
                let owned;
                let rgb = match scenes {
                    Scenes::Photo(photo) => &photo.rgb,
                    _ => {
                        owned = load_photo_scene(path)
                            .map_err(|e| ProcessorError::Other(e.to_string()))?;
                        &owned.rgb
                    }
                };
                let encoder = self.encoder(ctx)?;
                if mode == PhotoViews::Center {
                    encoder.encode_images(std::slice::from_ref(rgb))?
                } else {
                    encoder.encode_images(&make_tag_views(rgb, mode))?
                }
            }
        };
        let blob = vectors_to_blob(&vectors);
        let dimension = vectors.ncols() as i64;
        let feature = match cached {
            None => TaggingFeature {
                media_id: id,
                recipe,
                source_mtime_ns: mtime_ns,
                source_size: size,
                dimension,
                vectors: blob,
                ram_model: None,
                ram_scores: None,
            },
            Some(mut f) => {
                f.recipe = recipe;
                f.source_mtime_ns = mtime_ns;
                f.source_size = size;
                f.dimension = dimension;
                f.vectors = blob;
                if changed_file {
                    f.ram_model = None;
                    f.ram_scores = None;
                }
                f
            }
        };
        let row = feature.clone();
        s.run(move |c| Box::pin(async move { repo::put_feature(c, &row).await }))?;
        Ok(Features {
            vectors: Some(vectors),
            cache: Some(feature),
        })
    }

    /// `TagDetector._apply_ram`.
    fn apply_ram(
        &mut self,
        media: &MediaRow,
        s: &mut Session,
        scenes: &Scenes,
        cache: Option<TaggingFeature>,
        result: &mut IndexMap<String, TagPrediction>,
    ) -> Result<(), ProcessorError> {
        let detector = self.detector.as_mut().expect("detector");
        let labels = detector.ram_label_union();
        if labels.is_empty() {
            return Ok(());
        }
        let ram: &mut RamTagger = detector.ram.as_mut().expect("ram");
        let mut cached: Map<String, Value> = match &cache {
            Some(f) if f.ram_model.as_deref() == Some(ram.signature.as_str()) => f
                .ram_scores
                .as_deref()
                .and_then(|t| serde_json::from_str::<Value>(t).ok())
                .and_then(|v| match v {
                    Value::Object(m) => Some(m),
                    _ => None,
                })
                .unwrap_or_default(),
            _ => Map::new(),
        };
        let missing: Vec<_> = labels
            .iter()
            .filter(|label| !cached.get(*label).is_some_and(Value::is_number))
            .map(String::as_str)
            .collect();
        if !missing.is_empty() {
            let owned;
            let rgb = match scenes {
                Scenes::Photo(photo) => &photo.rgb,
                _ => {
                    owned = load_photo_scene(Path::new(&media.path))
                        .map_err(|e| ProcessorError::Other(e.to_string()))?;
                    &owned.rgb
                }
            };
            for (label, score) in ram.predict(rgb, &missing)? {
                cached.insert(label, Value::from(f64::from(score)));
            }
            if let Some(mut f) = cache {
                f.ram_model = Some(ram.signature.clone());
                f.ram_scores = Some(py_json_dumps(&Value::Object(cached.clone())));
                s.run(move |c| Box::pin(async move { repo::put_feature(c, &f).await }))?;
            }
        }
        let scores: HashMap<String, f64> = cached
            .iter()
            .filter_map(|(k, v)| v.as_f64().map(|f| (k.clone(), f)))
            .collect();
        detector.apply_ram(result, &scores);
        Ok(())
    }

    /// `TagDetector(tags, session)`: tag text vectors, presets, learned
    /// thresholds when `tagging.learn_from_feedback`, RAM++ for the hybrid
    /// backend.
    fn build_detector(
        &mut self,
        ctx: &Context,
        s: &mut Session,
        tags: &[String],
    ) -> Result<TagDetector, ProcessorError> {
        let st = Arc::clone(&ctx.settings);
        let clip = self.encoder(ctx)?;
        let models_dir = ctx.models_dir();
        let mut detector = TagDetector::for_index(
            tags,
            &st.tagging,
            self.index()?.model.model_name(),
            &self.recipe_model()?,
            &*clip,
            || {
                let path =
                    resolve_ram_model_path(st.tagging.ram_model_path.as_deref(), &models_dir)?;
                RamTagger::new(&path, st.processors.prefer_gpu)
            },
        )?;
        if st.tagging.learn_from_feedback {
            let recipe = detector.recipe.clone();
            let rows =
                s.run(move |c| Box::pin(async move { repo::clip_feedback(c, &recipe).await }))?;
            let mut feedback = Vec::with_capacity(rows.len());
            for (tag, accepted, blob, dimension) in rows {
                feedback.push(ClipFeedback {
                    tag,
                    accepted,
                    vectors: vectors_from_blob(&blob, dimension)?,
                });
            }
            detector.learn_thresholds(&feedback);
            if let Some(signature) = detector.ram.as_ref().map(|r| r.signature.clone()) {
                let rows = s.run(move |c| {
                    Box::pin(async move { repo::ram_feedback(c, &signature).await })
                })?;
                let feedback: Vec<RamFeedback> = rows
                    .into_iter()
                    .map(|(tag, accepted, scores)| RamFeedback {
                        tag,
                        accepted,
                        scores: scores
                            .as_deref()
                            .and_then(|t| serde_json::from_str::<HashMap<String, f64>>(t).ok()),
                    })
                    .collect();
                detector.learn_ram_thresholds(&feedback, &st.tagging);
            }
        }
        Ok(detector)
    }

    /// A tagger for `tags` only (`app/tasks/auto_tagging.py`'s detector).
    pub fn with_tags(
        ctx: &Context,
        s: &mut Session,
        tags: &[String],
    ) -> Result<AutoTagger, ProcessorError> {
        let mut tagger = AutoTagger::default();
        tagger.bind_index(ctx, s)?;
        tagger.detector = Some(tagger.build_detector(ctx, s, tags)?);
        tagger.active = true;
        Ok(tagger)
    }

    /// `detector.predict(media, session)`: features from the cache, the
    /// stored embeddings or the file itself.
    pub fn predict_media(
        &mut self,
        ctx: &Context,
        media: &MediaRow,
        s: &mut Session,
    ) -> Result<IndexMap<String, TagPrediction>, ProcessorError> {
        self.predict(ctx, media, s, &Scenes::Empty)
    }

    /// `TagDetector.predict`.
    fn predict(
        &mut self,
        ctx: &Context,
        media: &MediaRow,
        s: &mut Session,
        scenes: &Scenes,
    ) -> Result<IndexMap<String, TagPrediction>, ProcessorError> {
        let Features { vectors, cache } = self.tagging_vectors(ctx, media, s, scenes)?;
        let detector = self.detector.as_ref().expect("detector");
        let Some(vectors) = vectors else {
            return Ok(IndexMap::new());
        };
        if detector.names.is_empty() {
            return Ok(IndexMap::new());
        }
        let mut result = detector.predict_vectors(vectors.view());
        if detector.ram.is_some()
            && media.duration.is_none()
            && let Err(e) = self.apply_ram(media, s, scenes, cache, &mut result)
        {
            tracing::error!(
                "RAM++ failed for media {}; using CLIP predictions: {e}",
                media.id
            );
        }
        Ok(result)
    }
}

/// `apply_tag_predictions`: reconciles evaluated auto tags while keeping
/// manual tags and rejections; syncs the sidecar when anything changed.
pub fn apply_tag_predictions(
    ctx: &Context,
    s: &mut Session,
    media_id: i64,
    predictions: &IndexMap<String, TagPrediction>,
) -> Result<bool, ProcessorError> {
    let predictions: Vec<(String, TagPrediction)> = predictions
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let changed = s.tx(move |c| {
        Box::pin(async move {
            let rejected = repo::rejected_tag_names(c, media_id).await?;
            let links = repo::links_of_media(c, media_id).await?;
            let mut changed = false;
            for (name, prediction) in &predictions {
                let name = name.to_lowercase();
                let existing = links.get(&name);
                if existing.is_some_and(|l| l.auto_score.is_none()) {
                    continue;
                }
                if rejected.contains(&name) || !prediction.matched() {
                    if let Some(link) = existing {
                        repo::delete_link(c, media_id, link.tag_id).await?;
                        changed = true;
                    }
                    continue;
                }
                let tag_id = match existing {
                    None => repo::tag_id_or_create(c, &name).await?,
                    Some(link) => {
                        if link.auto_score == Some(prediction.score)
                            && link.auto_source.as_deref() == Some(prediction.source.as_str())
                        {
                            continue;
                        }
                        link.tag_id
                    }
                };
                repo::put_auto_link(c, media_id, tag_id, prediction.score, &prediction.source)
                    .await?;
                changed = true;
            }
            Ok(changed)
        })
    })?;
    if changed {
        sync_sidecar(ctx, s, media_id)?;
    }
    Ok(changed)
}

/// `sync_sidecar` ([`crate::sidecars::sync_sidecar`]) as a processor error.
pub fn sync_sidecar(ctx: &Context, s: &mut Session, media_id: i64) -> Result<(), ProcessorError> {
    crate::sidecars::sync_sidecar(ctx, s, media_id).map_err(|e| match e {
        crate::sidecars::SidecarError::Db(e) => ProcessorError::Db(e),
        crate::sidecars::SidecarError::Xmp(m) => ProcessorError::Other(m),
    })
}

impl MediaProcessor for AutoTagger {
    fn name(&self) -> &'static str {
        "auto_tagger"
    }

    fn order(&self) -> i32 {
        30
    }

    fn active(&self) -> bool {
        self.active
    }

    fn set_active(&mut self, active: bool) {
        self.active = active;
    }

    /// Builds the detector (tag text vectors, presets, learned thresholds,
    /// RAM++ for the hybrid backend) when auto tagging is on and the tag
    /// list is not empty.
    fn load_model(&mut self, ctx: &Context, s: &mut Session) -> Result<(), ProcessorError> {
        self.detector = None;
        let st = Arc::clone(&ctx.settings);
        self.bind_index(ctx, s)?;
        self.active = st.tagging.auto_tagging && self.index.is_some();
        if !self.active {
            return Ok(());
        }
        let tags = configured_tags(ctx);
        if tags.is_empty() {
            self.active = false;
            return Ok(());
        }
        self.detector = Some(self.build_detector(ctx, s, &tags)?);
        Ok(())
    }

    fn unload(&mut self) {
        self.detector = None;
    }

    fn process(
        &mut self,
        ctx: &Context,
        media: &mut MediaRow,
        s: &mut Session,
        scenes: &Scenes,
    ) -> Result<bool, ProcessorError> {
        if media.ran_auto_tagging {
            return Ok(true);
        }
        let index = self.index()?;
        let id = media.id;
        let embedded = if index.id() == 0 {
            media.embeddings_created
        } else {
            s.run(|c| Box::pin(clip_index::covered(c, index, id)))?
        };
        if !embedded {
            if !ctx.settings.processors.image_embedding_processor_active {
                media.ran_auto_tagging = true;
                s.save_media(media)?;
            }
            return Ok(true);
        }
        if self.detector.is_some() {
            let predictions = self.predict(ctx, media, s, scenes)?;
            if predictions.is_empty() {
                tracing::warn!("AutoTagger: missing tag features for media {}", media.id);
                if index.id() == 0 {
                    media.embeddings_created = false;
                    s.save_media(media)?;
                }
                return Ok(true);
            }
            apply_tag_predictions(ctx, s, media.id, &predictions)?;
        }
        media.ran_auto_tagging = true;
        s.save_media(media)?;
        Ok(true)
    }

    fn pending_condition(&self) -> Option<&'static str> {
        Some("media.ran_auto_tagging = 0")
    }

    fn reset_for_media(
        &mut self,
        _ctx: &Context,
        media: &mut MediaRow,
        _s: &mut Session,
    ) -> Result<(), ProcessorError> {
        media.ran_auto_tagging = false;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blob_round_trip() {
        let v = Array2::from_shape_vec((2, 3), vec![1.0f32, -2.0, 0.5, 3.0, 4.0, 5.0]).unwrap();
        let blob = vectors_to_blob(&v);
        assert_eq!(vectors_from_blob(&blob, 3).unwrap(), v);
        assert!(vectors_from_blob(&blob, 4).is_err());
    }
}
