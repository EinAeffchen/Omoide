//! `app/processors/exif.py`: the `ExifData` row of a media, kept location
//! set by hand, a marker row when nothing could be read.

use crate::processor::{Context, MediaProcessor, ProcessorError, Scenes};
use crate::session::Session;
use omoide_db::repo::exif::{self as repo, ExifFields};
use omoide_db::repo::media::MediaRow;
use omoide_media::exif::{ExifRecord, image_exif_record, video_exif_record};
use omoide_media::probe::{FFPROBE_TIMEOUT, ffprobe_json};
use std::path::Path;

#[derive(Debug, Default)]
pub struct ExifProcessor {
    active: bool,
}

fn fields(r: ExifRecord) -> ExifFields {
    ExifFields {
        make: r.make,
        model: r.model,
        timestamp: r.timestamp,
        iso: r.iso,
        exposure_time: r.exposure_time,
        aperture: r.aperture,
        focal_length: r.focal_length,
        lat: r.lat,
        lon: r.lon,
    }
}

impl MediaProcessor for ExifProcessor {
    fn name(&self) -> &'static str {
        "exif"
    }

    fn order(&self) -> i32 {
        0
    }

    fn active(&self) -> bool {
        self.active
    }

    fn set_active(&mut self, active: bool) {
        self.active = active;
    }

    fn load_model(&mut self, ctx: &Context, _s: &mut Session) -> Result<(), ProcessorError> {
        if ctx.settings.processors.exif_processor_active {
            self.active = true;
        }
        Ok(())
    }

    /// Videos are probed directly and photos without scenes still need
    /// their marker row.
    fn handles_empty_scenes(&self) -> bool {
        true
    }

    fn process(
        &mut self,
        ctx: &Context,
        media: &mut MediaRow,
        s: &mut Session,
        scenes: &Scenes,
    ) -> Result<bool, ProcessorError> {
        let id = media.id;
        if s.run(|c| Box::pin(repo::has_extracted(c, id)))? {
            return Ok(true);
        }
        let path = Path::new(&media.filename);
        // Read outside the transaction: probing and parsing take a while.
        let record: Option<ExifRecord> = if ctx.is_image_path(path) {
            // Python reads the EXIF of the opened scene image, so nothing
            // without a scene. The file is read again here: the opened
            // image keeps no bytes for HEIF and only the preview for RAW
            // (F99: RAW EXIF comes from the RAW file itself).
            match scenes {
                Scenes::Photo(_) => match std::fs::read(&media.path) {
                    Ok(data) => image_exif_record(&data),
                    Err(e) => {
                        tracing::error!("EXIF FAILED: {e}");
                        None
                    }
                },
                _ => None,
            }
        } else if ctx.is_video_path(path) {
            // ffmpeg.probe raises on failure: logged, marker row only.
            ffprobe_json(Path::new(&media.path), FFPROBE_TIMEOUT)
                .as_ref()
                .and_then(video_exif_record)
        } else {
            None
        };
        s.tx(|c| {
            Box::pin(async move {
                let manual = repo::take_pending_manual(&mut *c, id).await?;
                // The record, or the empty marker row so the pending
                // condition (row absence) treats the media as done.
                let row = record.map(fields).unwrap_or_default();
                repo::insert(&mut *c, id, &row).await?;
                if let Some(manual) = manual {
                    repo::restore_manual_location(&mut *c, id, &manual).await?;
                }
                Ok(())
            })
        })?;
        Ok(true)
    }

    fn pending_condition(&self) -> Option<&'static str> {
        Some(repo::PENDING_CONDITION)
    }

    fn reset_for_media(
        &mut self,
        _ctx: &Context,
        media: &mut MediaRow,
        s: &mut Session,
    ) -> Result<(), ProcessorError> {
        let id = media.id;
        s.run(|c| Box::pin(repo::reset_for_media(c, id)))?;
        Ok(())
    }
}
