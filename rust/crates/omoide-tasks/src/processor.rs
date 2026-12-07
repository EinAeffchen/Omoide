//! The processor interface (`app/processors/base.py`, PLAN.md §8.2).

use crate::session::Session;
use image::RgbImage;
use omoide_config::AppSettings;
use omoide_db::repo::media::MediaRow;
use omoide_db::repo::scenes::SceneRow;
use omoide_media::frames::PhotoScene;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What a processing task works with: the settings at task start and the
/// ffmpeg binary.
#[derive(Debug, Clone)]
pub struct Context {
    pub settings: Arc<AppSettings>,
    pub ffmpeg: Option<PathBuf>,
}

impl Context {
    pub fn thumb_dir(&self) -> PathBuf {
        self.settings.general.thumb_dir()
    }

    pub fn models_dir(&self) -> PathBuf {
        self.settings.general.models_dir()
    }

    pub fn is_image_path(&self, path: &Path) -> bool {
        has_suffix(path, &self.settings.scan.image_suffixes)
    }

    pub fn is_video_path(&self, path: &Path) -> bool {
        has_suffix(path, &self.settings.scan.video_suffixes)
    }
}

/// `Path(p).suffix.lower() in suffixes` (Python's suffix: from the last dot
/// of the name, none for a leading-dot-only name).
pub fn path_suffix_lower(path: &Path) -> String {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    match name.rfind('.') {
        Some(i) if i > 0 && i + 1 < name.len() => name[i..].to_lowercase(),
        _ => String::new(),
    }
}

fn has_suffix(path: &Path, suffixes: &[String]) -> bool {
    let suffix = path_suffix_lower(path);
    suffixes.contains(&suffix)
}

/// A video scene frame of this run (`(Scene, frame_rgb)`): the scene row is
/// already stored.
#[derive(Debug)]
pub struct VideoFrame {
    pub scene: SceneRow,
    pub frame: RgbImage,
}

/// The `scenes` argument of `process`.
#[derive(Debug)]
pub enum Scenes {
    /// `[]`
    Empty,
    /// `[PhotoScene]`
    Photo(Box<PhotoScene>),
    /// `[(Scene, frame), …]`: freshly extracted video frames.
    Video(Vec<VideoFrame>),
    /// `media.scenes`: stored scenes of an already extracted video.
    Stored(Vec<SceneRow>),
}

impl Scenes {
    pub fn len(&self) -> usize {
        match self {
            Scenes::Empty => 0,
            Scenes::Photo(_) => 1,
            Scenes::Video(v) => v.len(),
            Scenes::Stored(v) => v.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ProcessorError {
    #[error("{0}")]
    Db(#[from] sqlx::Error),
    #[error("{0}")]
    Ml(#[from] omoide_ml::MlError),
    #[error("{0}")]
    Other(String),
}

/// `MediaProcessor`.
pub trait MediaProcessor: Send {
    fn name(&self) -> &'static str;
    fn order(&self) -> i32;
    fn active(&self) -> bool;
    fn set_active(&mut self, active: bool);
    /// `load_model()`: sets `active` from the settings (never clears it) and
    /// loads what an active processor needs.
    fn load_model(&mut self, ctx: &Context, _s: &mut Session) -> Result<(), ProcessorError>;
    fn unload(&mut self) {}
    /// Whether `process` runs when the media produced no scenes.
    fn handles_empty_scenes(&self) -> bool {
        false
    }
    /// `process(media, session, scenes)`: `Ok(false)` is a handled failure
    /// (Python's `False`), `Err` an exception.
    fn process(
        &mut self,
        ctx: &Context,
        media: &mut MediaRow,
        s: &mut Session,
        scenes: &Scenes,
    ) -> Result<bool, ProcessorError>;
    /// `get_pending_condition()`: SQL over `media`.
    fn pending_condition(&self) -> Option<&'static str>;
    /// `reset_for_media`: forget the processor's result for `media` (the
    /// caller saves `media` and commits).
    fn reset_for_media(
        &mut self,
        ctx: &Context,
        media: &mut MediaRow,
        s: &mut Session,
    ) -> Result<(), ProcessorError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suffixes_like_pathlib() {
        assert_eq!(path_suffix_lower(Path::new("/a/B.JPG")), ".jpg");
        assert_eq!(path_suffix_lower(Path::new("/a/.hidden")), "");
        assert_eq!(path_suffix_lower(Path::new("/a/x.tar.GZ")), ".gz");
        assert_eq!(path_suffix_lower(Path::new("/a/noext")), "");
        assert_eq!(path_suffix_lower(Path::new("/a/trailing.")), "");
    }
}
