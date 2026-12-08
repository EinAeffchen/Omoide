//! `app/processors/faces.py`: detects and embeds the faces of a media's
//! scene frames, stores them with a thumbnail each, unassigned.

use crate::processor::{Context, MediaProcessor, ProcessorError, Scenes};
use crate::session::Session;
use image::RgbImage;
use omoide_config::FaceDetectionModel;
use omoide_db::repo::embeddings;
use omoide_db::repo::faces::{self as repo, NewFace};
use omoide_db::repo::media::{self, MediaRow};
use omoide_media::decode::{exif_transpose, open_image, pillow_convert_rgb};
use omoide_media::frames::PROCESSING_MAX_DIM;
use omoide_media::thumbnails::{face_thumbnail_jpeg, get_thumb_folder, relative_thumb_path};
use omoide_ml::cv::{Mat, cvt_rgb2gray, laplacian, np_var_f64, resize_area};
use omoide_ml::faces::{
    Face, FaceAnalyzer, MERGE_IOU_THRESHOLD, crop_with_margin_bounds, estimate_frontality,
    merge_faces, needs_padded_retry,
};
use std::path::Path;

/// `_crop_with_margin`'s padding in `_parse_faces`.
const CROP_PAD: f64 = 0.2;

#[derive(Default)]
pub struct FaceProcessor {
    active: bool,
    model: Option<FaceAnalyzer>,
}

pub(crate) fn detector_pack(model: FaceDetectionModel) -> &'static str {
    match model {
        FaceDetectionModel::BuffaloL => "buffalo_l",
        FaceDetectionModel::BuffaloS => "buffalo_s",
    }
}

/// `_stored_bbox_to_xyxy`: a stored `[x, y, w, h]` (JSON) as corners.
pub(crate) fn stored_bbox_to_xyxy(bbox: Option<&str>) -> Option<[i64; 4]> {
    let values: Vec<f64> = serde_json::from_str(bbox?).ok()?;
    if values.len() < 4 {
        return None;
    }
    let [x, y, w, h] = [values[0], values[1], values[2], values[3]].map(|v| v as i64);
    (w > 0 && h > 0).then_some([x, y, x + w, y + h])
}

/// `_iou` on integer corner boxes (Python floats).
pub(crate) fn iou(a: &[i64; 4], b: &[i64; 4]) -> f64 {
    let (ix1, iy1) = (a[0].max(b[0]), a[1].max(b[1]));
    let (ix2, iy2) = (a[2].min(b[2]), a[3].min(b[3]));
    let inter = (ix2 - ix1).max(0) * (iy2 - iy1).max(0);
    if inter == 0 {
        return 0.0;
    }
    let area_a = (a[2] - a[0]) * (a[3] - a[1]);
    let area_b = (b[2] - b[0]) * (b[3] - b[1]);
    let union = area_a + area_b - inter;
    if union > 0 {
        inter as f64 / union as f64
    } else {
        0.0
    }
}

/// Evenly spaced frame indices: `sorted({round(i·(n−1)/(k−1))})`.
fn sample_frames(n: usize, k: usize) -> Vec<usize> {
    if k == 1 {
        return vec![0];
    }
    let mut idx: Vec<usize> = (0..k)
        .map(|i| ((i * (n - 1)) as f64 / (k - 1) as f64).round_ties_even() as usize)
        .collect();
    idx.sort_unstable();
    idx.dedup();
    idx
}

fn crop(mat: &Mat, (x1, y1, x2, y2): (usize, usize, usize, usize)) -> Mat {
    let (w, h) = (x2 - x1, y2 - y1);
    let mut data = Vec::with_capacity(w * h * 3);
    for y in y1..y2 {
        let row = (y * mat.width + x1) * 3;
        data.extend_from_slice(&mat.data[row..row + w * 3]);
    }
    Mat::new(w, h, 3, data)
}

/// One accepted face: the row to insert and its unit embedding.
struct Entry {
    face: NewFace,
    embedding: Vec<f32>,
}

impl FaceProcessor {
    fn model(&mut self, ctx: &Context) -> Result<&mut FaceAnalyzer, ProcessorError> {
        if self.model.is_none() {
            let s = &ctx.settings;
            self.model = Some(FaceAnalyzer::new(
                &ctx.models_dir(),
                detector_pack(s.face_recognition.face_detection_model),
                s.face_recognition.face_recognition_min_confidence as f32,
                s.processors.prefer_gpu,
            )?);
        }
        Ok(self.model.as_mut().expect("loaded"))
    }

    /// `_parse_faces`: filters (confidence, crop size, sharpness), writes the
    /// thumbnails and returns the rows to store.
    fn parse_faces(
        ctx: &Context,
        faces: &[Face],
        scene: &Mat,
        media_path: &str,
        timestamp: Option<f64>,
    ) -> Vec<Entry> {
        let fr = &ctx.settings.face_recognition;
        let thumb_dir = ctx.thumb_dir();
        let stem = Path::new(media_path)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut out = Vec::new();
        for (i, f) in faces.iter().enumerate() {
            let det_score = f64::from(f.det_score);
            if det_score < fr.face_recognition_min_confidence {
                continue;
            }
            let [x1, y1, x2, y2] = f.bbox.map(|v| v as i64);
            let bounds = crop_with_margin_bounds(
                scene.width,
                scene.height,
                [x1, y1, x2 - x1, y2 - y1],
                CROP_PAD,
            );
            let crop = crop(scene, bounds);
            if ((crop.width * crop.height) as i64) < fr.face_recognition_min_face_pixels {
                continue;
            }
            if fr.face_sharpness_filter_enabled {
                let lap: Vec<f64> = laplacian(&cvt_rgb2gray(&crop))
                    .into_iter()
                    .map(f64::from)
                    .collect();
                if np_var_f64(&lap) < fr.face_sharpness_min_variance {
                    continue;
                }
            }
            let Some(raw) = f.embedding.as_ref() else {
                continue;
            };
            let millis = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis());
            let base = thumb_dir.join("faces");
            let folder = get_thumb_folder(
                &base,
                ctx.settings.general.thumb_dir_folder_size.max(1) as u64,
            )
            .unwrap_or_else(|_| base.clone());
            let file = folder.join(format!("{stem}_ins_{i}_{millis}.jpg"));
            let rgb = RgbImage::from_raw(crop.width as u32, crop.height as u32, crop.data)
                .expect("crop size");
            // Python lets a save error escape (the processor fails).
            match face_thumbnail_jpeg(&rgb).map(|jpeg| std::fs::write(&file, jpeg)) {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    tracing::warn!("Could not write face thumbnail {}: {e}", file.display())
                }
                Err(e) => tracing::warn!("Could not encode face thumbnail {}: {e}", file.display()),
            }
            let norm = raw.iter().map(|v| v * v).sum::<f32>().sqrt();
            let embedding = if norm > 0.0 {
                raw.iter().map(|v| v / norm).collect()
            } else {
                raw.clone()
            };
            out.push(Entry {
                face: NewFace {
                    thumbnail_path: relative_thumb_path(&thumb_dir, &file),
                    bbox: [x1, y1, x2 - x1, y2 - y1],
                    timestamp,
                    det_score: Some(det_score),
                    frontality: estimate_frontality(f.kps.as_ref()),
                },
                embedding,
            });
        }
        out
    }
}

/// A stored scene thumbnail as oriented RGB (`ImageOps.exif_transpose` +
/// `convert("RGB")`).
fn open_rgb(path: &Path) -> Result<RgbImage, String> {
    let img = open_image(path).map_err(|e| e.to_string())?;
    let orientation = img.orientation();
    let decoded = img.decode().map_err(|e| e.to_string())?;
    Ok(pillow_convert_rgb(&exif_transpose(decoded, orientation)))
}

impl MediaProcessor for FaceProcessor {
    fn name(&self) -> &'static str {
        "faces"
    }

    fn order(&self) -> i32 {
        20
    }

    fn active(&self) -> bool {
        self.active
    }

    fn set_active(&mut self, active: bool) {
        self.active = active;
    }

    /// Python builds the models on every `load_model`, active or not; the
    /// port loads them when the processor runs (F112).
    fn load_model(&mut self, ctx: &Context, _s: &mut Session) -> Result<(), ProcessorError> {
        let s = &ctx.settings;
        if s.general.enable_people && s.processors.face_processor_active {
            self.active = true;
            self.model(ctx)?;
        }
        Ok(())
    }

    fn process(
        &mut self,
        ctx: &Context,
        m: &mut MediaRow,
        s: &mut Session,
        scenes: &Scenes,
    ) -> Result<bool, ProcessorError> {
        let id = m.id;
        let done: Option<bool> = s.run(|c| {
            Box::pin(async move {
                sqlx::query_scalar("SELECT faces_extracted FROM media WHERE id = ?")
                    .bind(id)
                    .fetch_optional(c)
                    .await
            })
        })?;
        if done == Some(true) {
            return Ok(true);
        }
        let fr = ctx.settings.face_recognition.clone();
        let mut existing: Vec<[i64; 4]> = s
            .run(|c| Box::pin(repo::bboxes_of_media(c, id)))?
            .iter()
            .filter_map(|b| stored_bbox_to_xyxy(b.as_deref()))
            .collect();
        let max_frames = usize::try_from(fr.face_detection_max_video_frames.max(0)).unwrap_or(0);
        let all: Vec<usize> = (0..scenes.len()).collect();
        let selected = if m.duration.is_some() && max_frames > 0 && scenes.len() > max_frames {
            let picked = sample_frames(scenes.len(), max_frames);
            tracing::debug!(
                "Face detection: sampling {} of {} scene frames for {}",
                picked.len(),
                scenes.len(),
                m.path
            );
            picked
        } else {
            all
        };
        let thumb_dir = ctx.thumb_dir();
        let mut unreadable = 0usize;
        for &i in &selected {
            let (frame, timestamp): (std::borrow::Cow<'_, RgbImage>, Option<f64>) = match scenes {
                Scenes::Empty => continue,
                Scenes::Photo(p) => (std::borrow::Cow::Borrowed(&p.rgb), None),
                Scenes::Video(v) => (
                    std::borrow::Cow::Borrowed(&v[i].frame),
                    Some(v[i].scene.start_time),
                ),
                Scenes::Stored(rows) => {
                    let row = &rows[i];
                    let Some(rel) = row.thumbnail_path.as_deref() else {
                        return Err(ProcessorError::Other(format!(
                            "scene {} has no thumbnail",
                            row.id
                        )));
                    };
                    match open_rgb(&thumb_dir.join(rel)) {
                        Ok(img) => (std::borrow::Cow::Owned(img), Some(row.start_time)),
                        Err(e) => {
                            tracing::warn!("Could not read scene frame for {}: {e}", m.path);
                            unreadable += 1;
                            continue;
                        }
                    }
                }
            };
            if frame.width() == 0 || frame.height() == 0 {
                tracing::warn!("Skipping invalid scene array for media: {}", m.path);
                continue;
            }
            let mut scene = Mat::from_rgb(&frame);
            let (w, h) = (scene.width, scene.height);
            let max_dim = PROCESSING_MAX_DIM as usize;
            if w.max(h) > max_dim {
                let scale = max_dim as f64 / w.max(h) as f64;
                scene = resize_area(
                    &scene,
                    (w as f64 * scale) as usize,
                    (h as f64 * scale) as usize,
                );
            }
            let model = self.model(ctx)?;
            let mut faces = match model.analyze(&scene) {
                Ok(f) => f,
                Err(e) => {
                    tracing::error!("InsightFace failed on media {} scene: {e}", m.path);
                    continue;
                }
            };
            if needs_padded_retry(&faces, scene.height, scene.width) {
                let retried = model.detect_with_padding(&scene).unwrap_or_else(|e| {
                    tracing::error!("Padded-retry detection failed on media {}: {e}", m.path);
                    Vec::new()
                });
                if !retried.is_empty() {
                    let before = faces.len();
                    faces = merge_faces(faces, retried, MERGE_IOU_THRESHOLD);
                    if faces.len() > before {
                        tracing::debug!(
                            "Padded retry found {} additional face(s) in {}",
                            faces.len() - before,
                            m.path
                        );
                    }
                }
            }
            let mut entries = Self::parse_faces(ctx, &faces, &scene, &m.path, timestamp);
            if !existing.is_empty() && !entries.is_empty() {
                entries.retain(|e| {
                    let Some(b) = stored_bbox_to_xyxy(Some(&repo::bbox_json(&e.face.bbox))) else {
                        return false;
                    };
                    if existing
                        .iter()
                        .any(|x| iou(x, &b) > fr.rerun_face_iou_dedupe_threshold)
                    {
                        return false;
                    }
                    existing.push(b);
                    true
                });
            }
            if entries.is_empty() {
                continue;
            }
            s.tx(move |c| {
                Box::pin(async move {
                    for e in &entries {
                        let face_id = repo::insert(&mut *c, id, &e.face).await?;
                        embeddings::put_face_embedding(&mut *c, face_id, &e.embedding).await?;
                    }
                    Ok(())
                })
            })?;
        }
        if !selected.is_empty() && unreadable == selected.len() {
            m.processing_error =
                Some("Face detection failed: none of the scene frames could be read.".into());
            return Ok(false);
        }
        m.faces_extracted = true;
        let row = m.clone();
        s.run(move |c| Box::pin(async move { media::save_processing_state(c, &row).await }))?;
        Ok(true)
    }

    fn pending_condition(&self) -> Option<&'static str> {
        Some("media.faces_extracted = 0")
    }

    fn reset_for_media(
        &mut self,
        ctx: &Context,
        m: &mut MediaRow,
        s: &mut Session,
    ) -> Result<(), ProcessorError> {
        let id = m.id;
        let thumbs = s.tx(|c| Box::pin(repo::delete_unassigned_of_media(c, id)))?;
        let thumb_dir = ctx.thumb_dir();
        for rel in thumbs {
            let path = thumb_dir.join(rel);
            if let Err(e) = std::fs::remove_file(&path)
                && e.kind() != std::io::ErrorKind::NotFound
            {
                tracing::debug!("Failed to remove face thumbnail {}: {e}", path.display());
            }
        }
        m.faces_extracted = false;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_sampling_like_python() {
        // sorted({int(round(i * 39 / 14)) for i in range(15)})
        assert_eq!(
            sample_frames(40, 15),
            vec![0, 3, 6, 8, 11, 14, 17, 20, 22, 25, 28, 31, 33, 36, 39]
        );
        assert_eq!(sample_frames(5, 1), vec![0]);
        // round half to even: 0.5 → 0, 1.5 → 2, 2.5 → 2
        assert_eq!(sample_frames(4, 7), vec![0, 1, 2, 3]);
    }

    #[test]
    fn stored_boxes_and_iou() {
        assert_eq!(
            stored_bbox_to_xyxy(Some("[1, 2, 3, 4]")),
            Some([1, 2, 4, 6])
        );
        assert_eq!(stored_bbox_to_xyxy(Some("[1, 2, 0, 4]")), None);
        assert_eq!(stored_bbox_to_xyxy(None), None);
        assert!((iou(&[0, 0, 10, 10], &[5, 0, 15, 10]) - 1.0 / 3.0).abs() < 1e-12);
        assert_eq!(iou(&[0, 0, 1, 1], &[2, 2, 3, 3]), 0.0);
    }
}
