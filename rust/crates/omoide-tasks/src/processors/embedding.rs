//! `app/processors/embedding_extractor.py`: the CLIP search embedding of a
//! media (a photo's frame, or the normalized mean of a video's scene
//! embeddings) and the per-scene embeddings of videos.

use crate::processor::{Context, MediaProcessor, ProcessorError, Scenes};
use crate::session::Session;
use image::RgbImage;
use ndarray::{Array4, Axis};
use omoide_db::clip_index::{self, Index};
use omoide_db::repo::media::MediaRow;
use omoide_db::repo::{embeddings, media as media_repo, scenes as scene_repo};
use omoide_media::{frames::load_photo_scene, video::grab_single_jpeg};
use omoide_ml::clip::{ClipEncoder, get_index_encoder};
use std::path::Path;
use std::sync::Arc;
use std::time::SystemTime;

fn source_stamp(path: &Path) -> std::io::Result<(u64, SystemTime)> {
    let file = std::fs::metadata(path)?;
    Ok((file.len(), file.modified()?))
}

#[derive(Default)]
pub struct EmbeddingExtractor {
    active: bool,
    index: Option<Index>,
    clip: Option<Arc<ClipEncoder>>,
}

impl EmbeddingExtractor {
    pub fn for_index(index: Index) -> Self {
        Self {
            index: Some(index),
            ..Default::default()
        }
    }

    pub fn encoder(&mut self, ctx: &Context) -> Result<Arc<ClipEncoder>, ProcessorError> {
        if let Some(clip) = &self.clip {
            return Ok(Arc::clone(clip));
        }
        let s = &ctx.settings;
        let index = self
            .index
            .ok_or_else(|| ProcessorError::Other(clip_index::NO_ACTIVE_INDEX.into()))?;
        let clip = get_index_encoder(
            index.model,
            &ctx.models_dir(),
            s.processors.prefer_gpu,
            index.id() != 0,
        )?;
        self.clip = Some(Arc::clone(&clip));
        Ok(clip)
    }

    /// `_get_embeddings_batch`: encodes in chunks of
    /// `processors.embedding_batch_size`.
    fn embed(
        &mut self,
        ctx: &Context,
        images: &[&RgbImage],
    ) -> Result<Vec<Vec<f32>>, ProcessorError> {
        let clip = self.encoder(ctx)?;
        let batch =
            usize::try_from(ctx.settings.processors.embedding_batch_size.max(1)).unwrap_or(1);
        let side = clip.image_size() as usize;
        let mut out = Vec::with_capacity(images.len());
        for chunk in images.chunks(batch) {
            let mut pixels = Array4::<f32>::zeros((chunk.len(), 3, side, side));
            for (i, img) in chunk.iter().enumerate() {
                pixels
                    .index_axis_mut(Axis(0), i)
                    .assign(&clip.preprocess(img));
            }
            let features = clip.encode_pixels(&pixels)?;
            out.extend(features.outer_iter().map(|row| row.to_vec()));
        }
        Ok(out)
    }
}

/// `arr.mean(axis=0)` of float32 rows, normalized (numpy's pairwise sum is
/// approximated by a float64 accumulator).
fn mean_normalized(vectors: &[Vec<f32>]) -> Vec<f32> {
    let dim = vectors[0].len();
    let n = vectors.len() as f64;
    let mut avg: Vec<f32> = (0..dim)
        .map(|j| (vectors.iter().map(|v| f64::from(v[j])).sum::<f64>() / n) as f32)
        .collect();
    let norm = avg
        .iter()
        .map(|x| f64::from(*x).powi(2))
        .sum::<f64>()
        .sqrt() as f32;
    if norm > 0.0 {
        avg.iter_mut().for_each(|x| *x /= norm);
    }
    avg
}

impl MediaProcessor for EmbeddingExtractor {
    fn name(&self) -> &'static str {
        "embedding_extractor"
    }

    fn order(&self) -> i32 {
        10
    }

    fn active(&self) -> bool {
        self.active
    }

    fn set_active(&mut self, active: bool) {
        self.active = active;
    }

    /// Loads (and keeps warm) the shared CLIP encoder when active. A run
    /// forced on while the setting is off loads it on first use (F107).
    fn load_model(&mut self, ctx: &Context, s: &mut Session) -> Result<(), ProcessorError> {
        let model = ctx.settings.ai.clip_model;
        let index = s
            .run(|c| Box::pin(clip_index::active(c, model)))?
            .map(|(index, _)| index);
        if self.index != index {
            self.index = index;
            self.clip = None;
        }
        self.active = index.is_some() && ctx.settings.processors.image_embedding_processor_active;
        Ok(())
    }

    fn process(
        &mut self,
        ctx: &Context,
        media: &mut MediaRow,
        s: &mut Session,
        scenes: &Scenes,
    ) -> Result<bool, ProcessorError> {
        let Some(index) = self.index else {
            return Err(ProcessorError::Other(clip_index::NO_ACTIVE_INDEX.into()));
        };
        let id = media.id;
        let done = if index.id() == 0 {
            media.embeddings_created
        } else {
            s.run(|c| Box::pin(clip_index::covered(c, index, id)))?
        };
        if done {
            return Ok(true);
        }
        let saved = self.index_media(ctx, media, s, Some(scenes), false)?;
        media.embeddings_created = saved;
        Ok(saved)
    }

    fn pending_condition(&self) -> Option<&'static str> {
        match self.index {
            Some(index) if index.id() > 0 => Some(clip_index::PENDING_CONDITION),
            Some(_) => Some("media.embeddings_created = 0"),
            None => Some("0"),
        }
    }

    fn reset_for_media(
        &mut self,
        _ctx: &Context,
        media: &mut MediaRow,
        s: &mut Session,
    ) -> Result<(), ProcessorError> {
        let id = media.id;
        s.tx(|c| Box::pin(clip_index::invalidate(c, id, None)))?;
        media.embeddings_created = false;
        Ok(())
    }
}

impl EmbeddingExtractor {
    /// Decode outside the write transaction and publish one complete media unit.
    /// Scene changes and source changes invalidate the snapshot before it is committed.
    pub fn index_media(
        &mut self,
        ctx: &Context,
        media: &MediaRow,
        s: &mut Session,
        prepared: Option<&Scenes>,
        building: bool,
    ) -> Result<bool, ProcessorError> {
        let index = self.index.expect("index selected");
        let id = media.id;
        let path = Path::new(&media.path);
        let stamp = source_stamp(path).map_err(|e| ProcessorError::Other(e.to_string()))?;
        let boundaries = s.run(|c| Box::pin(scene_repo::for_media(c, id)))?;
        let mut scene_vectors = Vec::new();
        let vector = if ctx.is_image_path(path)
            || media.duration.is_none() && boundaries.is_empty() && !ctx.is_video_path(path)
        {
            if let Some(Scenes::Photo(photo)) = prepared {
                self.embed(ctx, &[&photo.rgb])?.remove(0)
            } else {
                let photo =
                    load_photo_scene(path).map_err(|e| ProcessorError::Other(e.to_string()))?;
                self.embed(ctx, &[&photo.rgb])?.remove(0)
            }
        } else {
            let frames = match prepared {
                Some(Scenes::Video(frames)) => Some(frames.as_slice()),
                _ => None,
            };
            let ffmpeg = ctx.ffmpeg.as_deref();
            let grab = |time| {
                ffmpeg
                    .and_then(|binary| grab_single_jpeg(binary, path, time))
                    .ok_or_else(|| {
                        ProcessorError::Other(format!("Could not read video frame at {time}s"))
                    })
            };
            if boundaries.is_empty() {
                self.embed(ctx, &[&grab(0.0)?])?.remove(0)
            } else {
                let mut vectors = Vec::new();
                for chunk in boundaries.chunks(4) {
                    let mut images = Vec::with_capacity(chunk.len());
                    for boundary in chunk {
                        let frame = frames.and_then(|frames| {
                            frames.iter().find(|f| {
                                f.scene.id == boundary.id
                                    && f.scene.start_time == boundary.start_time
                                    && f.scene.end_time == boundary.end_time
                            })
                        });
                        let image = match frame {
                            Some(frame) => frame.frame.clone(),
                            None => grab(boundary.start_time)?,
                        };
                        images.push(image);
                    }
                    vectors.extend(self.embed(ctx, &images.iter().collect::<Vec<_>>())?);
                }
                let mean = mean_normalized(&vectors);
                scene_vectors.extend(boundaries.iter().map(|s| s.id).zip(vectors));
                mean
            }
        };
        let path = media.path.clone();
        let duration = media.duration;
        s.tx(move |c| {
            Box::pin(async move {
                let Some(current) = media_repo::get(&mut *c, id).await? else {
                    return Ok(false);
                };
                if current.path != path
                    || current.duration != duration
                    || current.missing_since.is_some()
                    || current.processing_error.is_some()
                {
                    return Ok(false);
                }
                if source_stamp(Path::new(&path)).ok() != Some(stamp) {
                    return Ok(false);
                }
                let current_scenes = scene_repo::for_media(&mut *c, id).await?;
                let key =
                    |s: &scene_repo::SceneRow| (s.id, s.start_time.to_bits(), s.end_time.to_bits());
                if !boundaries
                    .iter()
                    .map(key)
                    .eq(current_scenes.iter().map(key))
                {
                    return Ok(false);
                }
                let mut targets = vec![index];
                if clip_index::mirrors_legacy(&mut *c, index).await? {
                    targets.push(Index::legacy(index.model));
                }
                for target in targets {
                    for (scene, vector) in &scene_vectors {
                        embeddings::put_scene_embedding(&mut *c, target, *scene, id, vector)
                            .await?;
                    }
                    embeddings::put_media_embedding(&mut *c, target, id, &vector).await?;
                }
                if index.id() > 0 {
                    clip_index::record_coverage(&mut *c, index, id).await?;
                }
                if !building {
                    sqlx::query("UPDATE media SET embeddings_created=1 WHERE id=?")
                        .bind(id)
                        .execute(c)
                        .await?;
                }
                Ok(true)
            })
        })
        .map_err(Into::into)
    }
}
