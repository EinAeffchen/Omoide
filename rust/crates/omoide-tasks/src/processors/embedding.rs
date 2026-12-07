//! `app/processors/embedding_extractor.py`: the CLIP search embedding of a
//! media (a photo's frame, or the normalized mean of a video's scene
//! embeddings) and the per-scene embeddings of videos.

use crate::processor::{Context, MediaProcessor, ProcessorError, Scenes};
use crate::session::Session;
use image::RgbImage;
use ndarray::{Array4, Axis};
use omoide_db::repo::embeddings;
use omoide_db::repo::media::MediaRow;
use omoide_media::decode::{open_image, pillow_convert_rgb};
use omoide_ml::clip::{ClipEncoder, get_clip_encoder};
use std::sync::Arc;

#[derive(Default)]
pub struct EmbeddingExtractor {
    active: bool,
    clip: Option<Arc<ClipEncoder>>,
}

impl EmbeddingExtractor {
    fn encoder(&mut self, ctx: &Context) -> Result<Arc<ClipEncoder>, ProcessorError> {
        if let Some(clip) = &self.clip {
            return Ok(Arc::clone(clip));
        }
        let s = &ctx.settings;
        let clip = get_clip_encoder(
            s.ai.clip_model.hf_repo(),
            &ctx.models_dir(),
            s.processors.prefer_gpu,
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
    fn load_model(&mut self, ctx: &Context, _s: &mut Session) -> Result<(), ProcessorError> {
        if ctx.settings.processors.image_embedding_processor_active {
            self.active = true;
            self.encoder(ctx)?;
        }
        Ok(())
    }

    fn process(
        &mut self,
        ctx: &Context,
        media: &mut MediaRow,
        s: &mut Session,
        scenes: &Scenes,
    ) -> Result<bool, ProcessorError> {
        let id = media.id;
        let done: Option<bool> = s.run(|c| {
            Box::pin(async move {
                sqlx::query_scalar("SELECT embeddings_created FROM media WHERE id = ?")
                    .bind(id)
                    .fetch_optional(c)
                    .await
            })
        })?;
        if done == Some(true) {
            return Ok(true);
        }
        let mut found: Vec<Vec<f32>> = Vec::new();
        match scenes {
            Scenes::Stored(rows) => {
                for scene in rows {
                    let sid = scene.id;
                    let stored = s.run(|c| Box::pin(embeddings::scene_embedding(c, sid)))?;
                    match stored {
                        None => {
                            // No stored embedding (e.g. a scene made by hand):
                            // computed from its thumbnail when CLIP is loaded.
                            let Some(rel) = scene
                                .thumbnail_path
                                .as_deref()
                                .filter(|_| self.clip.is_some())
                            else {
                                tracing::debug!(
                                    "EmbeddingExtractor: no stored embedding for scene {sid}; skipping"
                                );
                                continue;
                            };
                            let path = ctx.thumb_dir().join(rel);
                            let computed = open_image(&path)
                                .and_then(|img| img.decode())
                                .map_err(|e| ProcessorError::Other(e.to_string()))
                                .and_then(|img| self.embed(ctx, &[&pillow_convert_rgb(&img)]));
                            match computed {
                                Ok(mut v) if !v.is_empty() => {
                                    let vec = v.remove(0);
                                    let row = vec.clone();
                                    s.run(move |c| {
                                        Box::pin(async move {
                                            embeddings::put_scene_embedding(c, sid, id, &row).await
                                        })
                                    })?;
                                    found.push(vec);
                                }
                                Ok(_) => {}
                                Err(_) => tracing::warn!(
                                    "EmbeddingExtractor: failed to compute embedding for scene {sid}"
                                ),
                            }
                        }
                        Some(None) => {
                            tracing::debug!(
                                "EmbeddingExtractor: invalid stored embedding for scene {sid}; skipping"
                            );
                        }
                        Some(Some(v)) if v.is_empty() => {
                            tracing::debug!(
                                "EmbeddingExtractor: invalid stored embedding for scene {sid}; skipping"
                            );
                        }
                        Some(Some(v)) => found.push(v),
                    }
                }
            }
            Scenes::Photo(photo) => {
                found = self.embed(ctx, &[&photo.rgb])?;
            }
            Scenes::Video(frames) => {
                let images: Vec<&RgbImage> = frames.iter().map(|f| &f.frame).collect();
                let vectors = self.embed(ctx, &images)?;
                let rows: Vec<(i64, Vec<f32>)> = frames
                    .iter()
                    .map(|f| f.scene.id)
                    .zip(vectors.iter().cloned())
                    .collect();
                s.tx(move |c| {
                    Box::pin(async move {
                        for (sid, v) in &rows {
                            embeddings::put_scene_embedding(&mut *c, *sid, id, v).await?;
                        }
                        Ok(())
                    })
                })?;
                found = vectors;
            }
            Scenes::Empty => {}
        }
        if found.is_empty() {
            tracing::warn!(
                "EmbeddingExtractor: no embeddings produced for {}",
                media.path
            );
            return Ok(true);
        }
        let vector = if media.duration.is_none() {
            found.swap_remove(0)
        } else {
            mean_normalized(&found)
        };
        media.embeddings_created = true;
        let row = media.clone();
        s.tx(move |c| {
            Box::pin(async move {
                embeddings::put_media_embedding(&mut *c, id, &vector).await?;
                omoide_db::repo::media::save_processing_state(&mut *c, &row).await
            })
        })?;
        Ok(true)
    }

    fn pending_condition(&self) -> Option<&'static str> {
        Some("media.embeddings_created = 0")
    }

    fn reset_for_media(
        &mut self,
        _ctx: &Context,
        media: &mut MediaRow,
        _s: &mut Session,
    ) -> Result<(), ProcessorError> {
        media.embeddings_created = false;
        Ok(())
    }
}
