//! `app/processors/blur.py`: `media.laplacian_score`, the median blur
//! score of up to five frames.

use crate::processor::{Context, MediaProcessor, ProcessorError, Scenes};
use crate::session::Session;
use image::GrayImage;
use omoide_db::repo::media::{self, MediaRow};
use omoide_media::decode::{DecodeError, open_image};
use omoide_ml::blur::{NO_SCORE, laplacian_score, median_score, sample_indices};
use omoide_ml::cv::Mat;
use omoide_ml::phash::pillow_convert_l;

#[derive(Debug, Default)]
pub struct BlurProcessor {
    active: bool,
}

fn gray_mat(gray: &GrayImage) -> Mat {
    Mat::new(
        gray.width() as usize,
        gray.height() as usize,
        1,
        gray.as_raw().clone(),
    )
}

/// `Image.open(thumb).convert("L")` (no EXIF transpose, like Python).
fn open_gray(path: &std::path::Path) -> Result<GrayImage, DecodeError> {
    Ok(pillow_convert_l(&open_image(path)?.decode()?))
}

impl MediaProcessor for BlurProcessor {
    fn name(&self) -> &'static str {
        "blur"
    }

    fn order(&self) -> i32 {
        5
    }

    fn active(&self) -> bool {
        self.active
    }

    fn set_active(&mut self, active: bool) {
        self.active = active;
    }

    fn load_model(&mut self, ctx: &Context, _s: &mut Session) -> Result<(), ProcessorError> {
        if ctx.settings.processors.blur_processor_active {
            self.active = true;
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
        let stored = s.run(|c| Box::pin(media::get(c, id)))?;
        if stored.is_some_and(|row| row.laplacian_score.is_some()) {
            return Ok(true);
        }
        let mut scores = Vec::new();
        let indices = sample_indices(scenes.len());
        for i in indices {
            let mat = match scenes {
                Scenes::Empty => continue,
                Scenes::Photo(photo) => gray_mat(&photo.gray),
                Scenes::Video(frames) => Mat::from_rgb(&frames[i].frame),
                Scenes::Stored(rows) => {
                    let Some(rel) = rows[i].thumbnail_path.as_deref() else {
                        // `thumb_dir / None` raises TypeError in Python.
                        return Err(ProcessorError::Other(format!(
                            "scene {} has no thumbnail",
                            rows[i].id
                        )));
                    };
                    match open_gray(&ctx.thumb_dir().join(rel)) {
                        Ok(gray) => gray_mat(&gray),
                        // OSError (incl. Pillow's UnidentifiedImageError): skip the frame
                        Err(_) => continue,
                    }
                }
            };
            if mat.data.is_empty() {
                continue;
            }
            scores.push(laplacian_score(&mat));
        }
        if scores.is_empty() {
            // Python only adds the media here; the loop commits it.
            m.laplacian_score = Some(NO_SCORE);
            return Ok(true);
        }
        m.laplacian_score = Some(median_score(&scores));
        s.save_media(m)?;
        Ok(true)
    }

    fn pending_condition(&self) -> Option<&'static str> {
        Some("media.laplacian_score IS NULL")
    }

    fn reset_for_media(
        &mut self,
        _ctx: &Context,
        m: &mut MediaRow,
        _s: &mut Session,
    ) -> Result<(), ProcessorError> {
        m.laplacian_score = None;
        Ok(())
    }
}
