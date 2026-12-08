//! `app/tasks/backfill.py`: face quality (`det_score`/`frontality` from the
//! stored face thumbnails) and video face timestamps (re-detection on the
//! scene start frames) for faces extracted before those columns existed.

use std::collections::HashSet;
use std::ffi::OsString;
use std::path::Path;
use std::time::Duration;

use crate::concurrency::heavy_writer;
use crate::media_processing::{TaskError, is_task_cancelled};
use crate::processor::Context;
use crate::processors::faces::{detector_pack, iou, stored_bbox_to_xyxy};
use crate::session::Session;
use crate::state::{clear_task_progress, set_task_progress};
use omoide_db::repo::tasks::{self, status};
use omoide_media::decode::decode_jpeg_color;
use omoide_media::process::run_silent_bytes;
use omoide_media::pyfmt::py_repr_f64;
use omoide_ml::cv::{Mat, copy_make_border, resize_area};
use omoide_ml::faces::{FaceAnalyzer, estimate_frontality};

const QUALITY_BATCH: i64 = 200;
/// Thumbnails are tight crops beyond SCRFD's anchor scales: padded by 40%
/// per side (gray 114) before re-detection.
const QUALITY_PAD: f64 = 0.4;
const PAD_FILL: [u8; 3] = [114, 114, 114];
const MAX_DET_DIM: usize = 1280;
/// Python's ffmpeg-python call has no timeout.
const FRAME_TIMEOUT: Duration = Duration::from_secs(600);

/// `face_proc.load_model()`: the processor's detector (and recognizer, which
/// Python loads too).
fn load_analyzer(ctx: &Context) -> Result<FaceAnalyzer, TaskError> {
    let s = &ctx.settings;
    FaceAnalyzer::new(
        &ctx.models_dir(),
        detector_pack(s.face_recognition.face_detection_model),
        s.face_recognition.face_recognition_min_confidence as f32,
        s.processors.prefer_gpu,
    )
    .map_err(|e| TaskError::Load {
        name: "faces",
        message: e.to_string(),
    })
}

/// A face thumbnail for the detector; `None` when it can't be read or
/// decoded. Python passes `cv2.imread`'s BGR to InsightFace, which swaps to
/// RGB for the network; [`omoide_ml::faces::scrfd::Scrfd::detect`] feeds
/// its input unswapped, so it gets the RGB image.
fn read_thumbnail(path: &Path) -> Option<Mat> {
    let data = std::fs::read(path).ok()?;
    let rgb = if data.starts_with(&[0xFF, 0xD8]) {
        decode_jpeg_color(&data)?
    } else {
        image::load_from_memory(&data).ok()?.to_rgb8()
    };
    Some(Mat::from_rgb(&rgb))
}

/// One face's `(det_score, frontality)`: the largest detection on the
/// padded thumbnail, `(0, 0)` when there is none.
pub fn rate_face(
    analyzer: &mut FaceAnalyzer,
    thumb_dir: &Path,
    rel: Option<&str>,
    face_id: i64,
) -> (f64, f64) {
    let Some(rel) = rel.filter(|r| !r.is_empty()) else {
        return (0.0, 0.0);
    };
    let path = thumb_dir.join(rel);
    if !path.exists() {
        return (0.0, 0.0);
    }
    let Some(img) = read_thumbnail(&path).filter(|m| !m.data.is_empty()) else {
        return (0.0, 0.0);
    };
    let pad_y = (img.height as f64 * QUALITY_PAD) as usize;
    let pad_x = (img.width as f64 * QUALITY_PAD) as usize;
    let padded = copy_make_border(&img, pad_y, pad_y, pad_x, pad_x, &PAD_FILL);
    let detections = match analyzer.detector.detect(&padded, analyzer.det_thresh) {
        Ok(d) => d,
        Err(e) => {
            tracing::debug!("Quality re-detection failed for face {face_id}: {e}");
            return (0.0, 0.0);
        }
    };
    // np.argmax of the float32 areas: the first largest
    let mut best: Option<(usize, f32)> = None;
    for (i, d) in detections.iter().enumerate() {
        let area = (d.bbox[2] - d.bbox[0]) * (d.bbox[3] - d.bbox[1]);
        if best.is_none_or(|(_, a)| area > a) {
            best = Some((i, area));
        }
    }
    let Some((best, _)) = best else {
        return (0.0, 0.0);
    };
    let det = &detections[best];
    let frontality = det
        .kps
        .as_ref()
        .and_then(|k| estimate_frontality(Some(k)))
        .unwrap_or(0.0);
    (f64::from(det.score), frontality)
}

/// `run_backfill_face_quality(task_id)`.
pub fn run_backfill_face_quality(
    s: &mut Session,
    ctx: &Context,
    task_id: &str,
) -> Result<(), TaskError> {
    let mut analyzer = load_analyzer(ctx)?;
    let id = task_id.to_string();
    let total = s.run(move |c| {
        Box::pin(async move {
            if tasks::get(&mut *c, &id).await?.is_none() {
                return Ok(None);
            }
            tasks::start(&mut *c, &id, false).await?;
            let total: i64 =
                sqlx::query_scalar("SELECT count(face.id) FROM face WHERE face.det_score IS NULL")
                    .fetch_one(&mut *c)
                    .await?;
            tasks::set_total(c, &id, total).await?;
            Ok(Some(total))
        })
    })?;
    let Some(total) = total else {
        tracing::error!("Task {task_id} not found.");
        return Ok(());
    };
    tracing::info!("Backfilling quality for {total} face(s).");
    let Some(_lock) = heavy_writer("backfill_face_quality", || is_task_cancelled(s, task_id))
    else {
        let id = task_id.to_string();
        s.run(move |c| {
            Box::pin(async move {
                if tasks::get(&mut *c, &id).await?.is_some() {
                    tasks::finish(c, &id, status::CANCELLED).await?;
                }
                Ok(())
            })
        })?;
        clear_task_progress(task_id);
        return Ok(());
    };
    set_task_progress(task_id, None, Some("backfilling_face_quality"));
    let thumb_dir = ctx.thumb_dir();
    let (mut processed, mut last_id) = (0i64, 0i64);
    loop {
        let id = task_id.to_string();
        let current = s.fresh(move |c| Box::pin(async move { tasks::status(c, &id).await }))?;
        if current.is_none_or(|st| st == status::CANCELLED) {
            tracing::info!("backfill_face_quality cancelled.");
            break;
        }
        let faces: Vec<(i64, Option<String>)> = s.run(move |c| {
            Box::pin(async move {
                sqlx::query_as(
                    "SELECT id, thumbnail_path FROM face WHERE det_score IS NULL AND id > ? ORDER BY id LIMIT ?",
                )
                .bind(last_id)
                .bind(QUALITY_BATCH)
                .fetch_all(c)
                .await
            })
        })?;
        let Some(&(last, _)) = faces.last() else {
            break;
        };
        last_id = last;
        let rated: Vec<(i64, f64, f64)> = faces
            .iter()
            .map(|(fid, thumb)| {
                let (score, frontality) =
                    rate_face(&mut analyzer, &thumb_dir, thumb.as_deref(), *fid);
                (*fid, score, frontality)
            })
            .collect();
        processed += faces.len() as i64;
        let id = task_id.to_string();
        s.tx(move |c| {
            Box::pin(async move {
                for (fid, score, frontality) in &rated {
                    sqlx::query("UPDATE face SET det_score = ?, frontality = ? WHERE id = ?")
                        .bind(score)
                        .bind(frontality)
                        .bind(fid)
                        .execute(&mut *c)
                        .await?;
                }
                sqlx::query("UPDATE processingtask SET processed = ? WHERE id = ?")
                    .bind(processed)
                    .bind(&id)
                    .execute(c)
                    .await?;
                Ok(())
            })
        })?;
        set_task_progress(
            task_id,
            Some(&format!("{processed} faces rated")),
            Some("backfilling_face_quality"),
        );
    }
    finish(s, task_id)?;
    clear_task_progress(task_id);
    tracing::info!("backfill_face_quality: rated {processed} face(s).");
    Ok(())
}

/// Completed unless cancelled, with the finish time (a missing task is
/// left alone).
fn finish(s: &mut Session, task_id: &str) -> Result<(), TaskError> {
    let id = task_id.to_string();
    s.run(move |c| {
        Box::pin(async move {
            let st = match tasks::status(&mut *c, &id).await?.as_deref() {
                None => return Ok(()),
                Some(status::CANCELLED) => status::CANCELLED,
                Some(_) => status::COMPLETED,
            };
            tasks::finish(c, &id, st).await
        })
    })?;
    Ok(())
}

/// `_extract_frame_rgb(path, ts)`: ffmpeg-python's
/// `ffmpeg -ss <ts> -i <path> -f image2 -vcodec mjpeg -vframes 1 pipe:`,
/// decoded like `cv2.imdecode`, as RGB.
///
/// Fix F130: Python hands this RGB frame to InsightFace, which expects BGR,
/// so the network sees swapped channels (unlike the pipeline that stored
/// the boxes being matched). Here the detector gets the frame the way the
/// faces processor's frames reach it.
fn extract_frame_rgb(ffmpeg: Option<&Path>, media_path: &str, ts: f64) -> Option<Mat> {
    let Some(ffmpeg) = ffmpeg else {
        tracing::debug!(
            "Frame extraction failed at {ts:.2}s from {media_path}: ffmpeg not available"
        );
        return None;
    };
    let args: Vec<OsString> = vec![
        "-ss".into(),
        py_repr_f64(ts).into(),
        "-i".into(),
        media_path.into(),
        "-f".into(),
        "image2".into(),
        "-vcodec".into(),
        "mjpeg".into(),
        "-vframes".into(),
        "1".into(),
        "pipe:".into(),
    ];
    match run_silent_bytes(ffmpeg, &args, FRAME_TIMEOUT) {
        Ok(out) if out.success() => decode_jpeg_color(&out.stdout).map(|rgb| Mat::from_rgb(&rgb)),
        Ok(out) => {
            tracing::debug!(
                "Frame extraction failed at {ts:.2}s from {media_path}: ffmpeg exited with {}",
                out.code()
            );
            None
        }
        Err(e) => {
            tracing::debug!("Frame extraction failed at {ts:.2}s from {media_path}: {e}");
            None
        }
    }
}

fn set_processed(s: &mut Session, task_id: &str, processed: i64) -> Result<(), TaskError> {
    let id = task_id.to_string();
    s.run(move |c| {
        Box::pin(async move {
            sqlx::query("UPDATE processingtask SET processed = ? WHERE id = ?")
                .bind(processed)
                .bind(id)
                .execute(c)
                .await
                .map(|_| ())
        })
    })?;
    Ok(())
}

/// The timestamps one video's NULL-timestamp faces get: the start of the
/// first scene (by start time) where a re-detected box overlaps theirs with
/// IoU > 0.3, else -1 (unresolvable; faces without a usable box keep NULL).
fn match_video_faces(
    analyzer: &mut FaceAnalyzer,
    ffmpeg: Option<&Path>,
    media_path: &str,
    faces: &[(i64, Option<String>)],
    scenes: &[f64],
) -> Vec<(i64, f64)> {
    let boxes: Vec<([i64; 4], i64)> = faces
        .iter()
        .filter_map(|(fid, bbox)| stored_bbox_to_xyxy(bbox.as_deref()).map(|b| (b, *fid)))
        .collect();
    let mut updated: Vec<(i64, f64)> = Vec::new();
    let mut done: HashSet<i64> = HashSet::new();
    for &scene_ts in scenes {
        let remaining: Vec<&([i64; 4], i64)> =
            boxes.iter().filter(|(_, f)| !done.contains(f)).collect();
        if remaining.is_empty() {
            break;
        }
        let Some(frame) = extract_frame_rgb(ffmpeg, media_path, scene_ts) else {
            continue;
        };
        let (h, w) = (frame.height, frame.width);
        let frame_det = if h.max(w) > MAX_DET_DIM {
            let scale = MAX_DET_DIM as f64 / h.max(w) as f64;
            resize_area(
                &frame,
                (w as f64 * scale) as usize,
                (h as f64 * scale) as usize,
            )
        } else {
            frame
        };
        let detections = match analyzer.detector.detect(&frame_det, analyzer.det_thresh) {
            Ok(d) => d,
            Err(e) => {
                tracing::debug!("Detection failed on frame: {e}");
                continue;
            }
        };
        for det in detections {
            let det_xyxy = det.bbox.map(|v| v as i64);
            let mut best: Option<i64> = None;
            let mut best_iou = 0.0f64;
            for (existing, fid) in &remaining {
                if done.contains(fid) {
                    continue;
                }
                let v = iou(&det_xyxy, existing);
                if v > best_iou {
                    best_iou = v;
                    best = Some(*fid);
                }
            }
            if let Some(fid) = best
                && best_iou > 0.3
            {
                updated.push((fid, scene_ts));
                done.insert(fid);
            }
        }
    }
    for (_, fid) in &boxes {
        if !done.contains(fid) {
            updated.push((*fid, -1.0));
        }
    }
    updated
}

/// `run_backfill_face_timestamps(task_id)`.
pub fn run_backfill_face_timestamps(
    s: &mut Session,
    ctx: &Context,
    task_id: &str,
) -> Result<(), TaskError> {
    let mut analyzer = load_analyzer(ctx)?;
    let id = task_id.to_string();
    let found = s.run(move |c| {
        Box::pin(async move {
            if tasks::get(&mut *c, &id).await?.is_none() {
                return Ok(false);
            }
            tasks::start(c, &id, false).await?;
            Ok(true)
        })
    })?;
    if !found {
        tracing::error!("Task {task_id} not found.");
        return Ok(());
    }
    set_task_progress(task_id, None, Some("preparing"));
    // No ORDER BY, like Python's query.
    let media_ids: Vec<i64> = s.run(|c| {
        Box::pin(async move {
            sqlx::query_scalar(
                "SELECT DISTINCT face.media_id FROM face JOIN media ON media.id = face.media_id \
                 WHERE face.timestamp IS NULL AND media.duration IS NOT NULL \
                 AND media.extracted_scenes IS 1 AND media.missing_since IS NULL",
            )
            .fetch_all(c)
            .await
        })
    })?;
    let id = task_id.to_string();
    let total = media_ids.len() as i64;
    s.run(move |c| Box::pin(async move { tasks::set_total(c, &id, total).await }))?;
    tracing::info!("Backfilling timestamps for {total} video(s).");
    for (idx, &media_id) in media_ids.iter().enumerate() {
        let id = task_id.to_string();
        if s.run(move |c| Box::pin(async move { tasks::status(c, &id).await }))?
            .as_deref()
            == Some(status::CANCELLED)
        {
            break;
        }
        let path: Option<String> = s.run(move |c| {
            Box::pin(async move {
                sqlx::query_scalar("SELECT path FROM media WHERE id = ?")
                    .bind(media_id)
                    .fetch_optional(c)
                    .await
            })
        })?;
        let Some(path) = path.filter(|p| !p.is_empty() && Path::new(p).exists()) else {
            set_processed(s, task_id, idx as i64 + 1)?;
            continue;
        };
        set_task_progress(task_id, Some(&path), Some("backfilling"));
        let faces: Vec<(i64, Option<String>)> = s.run(move |c| {
            Box::pin(async move {
                sqlx::query_as("SELECT id, bbox FROM face WHERE media_id = ? AND timestamp IS NULL")
                    .bind(media_id)
                    .fetch_all(c)
                    .await
            })
        })?;
        if faces.is_empty() {
            set_processed(s, task_id, idx as i64 + 1)?;
            continue;
        }
        let scenes: Vec<f64> = s.run(move |c| {
            Box::pin(async move {
                sqlx::query_scalar(
                    "SELECT start_time FROM scene WHERE media_id = ? ORDER BY start_time",
                )
                .bind(media_id)
                .fetch_all(c)
                .await
            })
        })?;
        let updates =
            match_video_faces(&mut analyzer, ctx.ffmpeg.as_deref(), &path, &faces, &scenes);
        let matched = updates.iter().filter(|(_, ts)| *ts != -1.0).count();
        let unmatched = updates.len() - matched;
        s.tx(move |c| {
            Box::pin(async move {
                for (fid, ts) in &updates {
                    sqlx::query("UPDATE face SET timestamp = ? WHERE id = ?")
                        .bind(ts)
                        .bind(fid)
                        .execute(&mut *c)
                        .await?;
                }
                Ok(())
            })
        })?;
        tracing::info!(
            "Media {media_id}: matched {matched}/{} null-timestamp face(s) ({unmatched} marked unresolvable).",
            faces.len()
        );
        set_processed(s, task_id, idx as i64 + 1)?;
    }
    finish(s, task_id)?;
    clear_task_progress(task_id);
    Ok(())
}
