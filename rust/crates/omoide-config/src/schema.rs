//! The settings persisted in `config.yaml`: a 1:1 port of `app/config/schema.py`.
//!
//! Field order matches the pydantic models (it is the key order of the saved
//! YAML and of `GET /api/config`). Validation follows pydantic's lax mode (see
//! [`crate::lax`]) plus the model validators:
//!
//! - `face_recognition.preset`: when the key is given and is not `custom`, the
//!   preset's values **overwrite** the explicit fields; when it is absent the
//!   preset is inferred from the values (no match: `custom`).
//! - `scan.IMAGE_SUFFIXES` always gets the RAW suffixes appended (deduplicated).
//! - `tagging.calibrated_thresholds`: cutoffs finite in `[-1, 1]`, tag names
//!   stripped and lowercased.
//! - range checks: `tagging.similarity_threshold` 0..=1, `tagging.target_precision`
//!   0.5..=1, `face_recognition.rerun_face_iou_dedupe_threshold` 0..=1.
//!
//! Runtime-only adjustments (`is_docker`, `presentation_mode`, Docker
//! `media_dirs`, `data_dir`) are applied by [`AppSettings::finalize`].

use crate::lax;
use crate::pypath;
use indexmap::IndexMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::path::PathBuf;

/// RAW suffixes (`app/raw.py::RAW_SUFFIXES`), sorted as `_include_raw_formats` appends them.
pub const RAW_SUFFIXES: [&str; 12] = [
    ".arw", ".cr2", ".cr3", ".dng", ".nef", ".nrw", ".orf", ".pef", ".raf", ".raw", ".rw2", ".srw",
];

// ---------------------------------------------------------------------------
// enums

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DuplicateKeepRule {
    Biggest,
    Smallest,
    #[default]
    HighestRes,
    LowestRes,
    Oldest,
    Newest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DuplicateHandlingRule {
    #[default]
    Keep,
    Remove,
    Blacklist,
    Delete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaggingBackend {
    #[default]
    Clip,
    Hybrid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PhotoViews {
    #[default]
    Center,
    Full,
    Multi,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VideoConversionMode {
    #[default]
    Off,
    KeepOriginal,
    ReplaceOriginal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FaceDetectionModel {
    /// SCRFD-10G (buffalo_l): most accurate, slowest.
    #[default]
    BuffaloL,
    /// SCRFD-500M (buffalo_s): ~4x faster on CPU, misses more small faces.
    BuffaloS,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FaceClusteringPreset {
    Strict,
    Normal,
    Loose,
    Custom,
    /// Internal marker: the input had no `preset` key (never (de)serialized).
    #[doc(hidden)]
    #[serde(skip)]
    Unset,
}

impl FaceClusteringPreset {
    fn unset() -> Self {
        FaceClusteringPreset::Unset
    }
}

/// CLIP model choices (`ClipModel`); serialized as the model name, parsed case-insensitively.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ClipModel {
    RobertaLargeVitH14,
    #[default]
    RobertaBaseVitB32,
    VitL14,
    VitB32,
}

impl ClipModel {
    /// Text search on normalized vectors. See docs/clip-calibration.md.
    pub fn search_default(self) -> f64 {
        match self {
            Self::RobertaBaseVitB32 => 0.70,
            Self::RobertaLargeVitH14 => 0.68,
            Self::VitB32 => 0.76,
            Self::VitL14 => 0.74,
        }
    }

    pub const ALL: [ClipModel; 4] = [
        ClipModel::RobertaLargeVitH14,
        ClipModel::RobertaBaseVitB32,
        ClipModel::VitL14,
        ClipModel::VitB32,
    ];

    pub fn model_name(self) -> &'static str {
        match self {
            ClipModel::RobertaLargeVitH14 => "xlm-roberta-large-ViT-H-14",
            ClipModel::RobertaBaseVitB32 => "xlm-roberta-base-ViT-B-32",
            ClipModel::VitL14 => "ViT-L-14",
            ClipModel::VitB32 => "ViT-B-32",
        }
    }

    pub fn embedding_size(self) -> usize {
        match self {
            ClipModel::RobertaLargeVitH14 => 1024,
            ClipModel::RobertaBaseVitB32 | ClipModel::VitB32 => 512,
            ClipModel::VitL14 => 768,
        }
    }

    pub fn pretrained(self) -> &'static str {
        match self {
            ClipModel::RobertaLargeVitH14 => "frozen_laion5b_s13b_b90k",
            ClipModel::RobertaBaseVitB32 => "laion5b_s13b_b90k",
            ClipModel::VitL14 => "laion2b_s32b_b82k",
            ClipModel::VitB32 => "laion2b_s34b_b79k",
        }
    }

    /// Hugging Face repo holding the ONNX export of these weights.
    pub fn hf_repo(self) -> &'static str {
        match self {
            ClipModel::RobertaLargeVitH14 => {
                "immich-app/XLM-Roberta-Large-ViT-H-14__frozen_laion5b_s13b_b90k"
            }
            ClipModel::RobertaBaseVitB32 => {
                "immich-app/XLM-Roberta-Base-ViT-B-32__laion5b_s13b_b90k"
            }
            ClipModel::VitL14 => "immich-app/ViT-L-14__laion2b-s32b-b82k",
            ClipModel::VitB32 => "immich-app/ViT-B-32__laion2b-s34b-b79k",
        }
    }

    /// Immutable revision of the FP32 export used by model-specific indexes.
    pub fn hf_revision(self) -> &'static str {
        match self {
            Self::RobertaLargeVitH14 => "2e0aad11b2cb3ebe2a4475a393d57793cd7e85ac",
            Self::RobertaBaseVitB32 => "111f6ddca817bb6cd8343c3e3dc5ce39d9ba54b0",
            Self::VitL14 => "e5110eda8c77f29d31f35237287eb7fe0b4508a0",
            Self::VitB32 => "19a057a0fb927cf239541300e74237cd56c7ffe2",
        }
    }

    /// `ClipModel._missing_`: case-insensitive name; the retired `convnext_base_w`
    /// maps to `xlm-roberta-base-ViT-B-32`. Anything else is an error.
    pub fn parse(value: &str) -> Option<ClipModel> {
        let lower = value.to_lowercase();
        if let Some(m) = Self::ALL
            .into_iter()
            .find(|m| m.model_name().to_lowercase() == lower)
        {
            return Some(m);
        }
        if lower == "convnext_base_w" {
            tracing::warn!(
                "CLIP model convnext_base_w is no longer supported; using xlm-roberta-base-ViT-B-32"
            );
            return Some(ClipModel::RobertaBaseVitB32);
        }
        None
    }
}

impl std::fmt::Display for ClipModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.model_name())
    }
}

impl Serialize for ClipModel {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.model_name())
    }
}

impl<'de> Deserialize<'de> for ClipModel {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let name = String::deserialize(d)?;
        ClipModel::parse(&name).ok_or_else(|| {
            serde::de::Error::custom(format!(
                "unknown CLIP model {name:?}, expected one of: {}",
                Self::ALL.map(|m| m.model_name()).join(", ")
            ))
        })
    }
}

// ---------------------------------------------------------------------------
// field helpers

fn de_path<'de, D: Deserializer<'de>>(d: D) -> Result<PathBuf, D::Error> {
    Ok(pypath::normalize(&String::deserialize(d)?))
}

fn de_opt_path<'de, D: Deserializer<'de>>(d: D) -> Result<Option<PathBuf>, D::Error> {
    Ok(Option::<String>::deserialize(d)?.map(|s| pypath::normalize(&s)))
}

fn ser_path<S: Serializer>(p: &std::path::Path, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&p.to_string_lossy())
}

fn ser_opt_path<S: Serializer>(p: &Option<PathBuf>, s: S) -> Result<S::Ok, S::Error> {
    match p {
        Some(p) => ser_path(p, s),
        None => s.serialize_none(),
    }
}

fn media_directory_path<E: serde::de::Error>(path: &str) -> Result<PathBuf, E> {
    if path.trim().is_empty() {
        return Err(E::custom("media directory path must not be blank"));
    }
    Ok(pypath::normalize(path))
}

fn de_media_path<'de, D: Deserializer<'de>>(d: D) -> Result<PathBuf, D::Error> {
    media_directory_path(&String::deserialize(d)?)
}

/// `GeneralSettings._coerce_media_dirs` followed by `list[MediaDirectory]` validation.
fn de_media_dirs<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<MediaDirectory>, D::Error> {
    use serde::de::Error;
    use serde_json::Value;
    let items = match Value::deserialize(d)? {
        Value::Null => return Ok(Vec::new()),
        Value::Array(items) => items,
        other => {
            return Err(D::Error::custom(format!(
                "media_dirs must be a list, got {other}"
            )));
        }
    };
    let mut out = Vec::new();
    for item in items {
        match item {
            Value::Object(mut map) => {
                let mut paths = ["path", "dir", "value"]
                    .into_iter()
                    .filter_map(|key| map.remove(key))
                    .filter(|value| !value.is_null())
                    .peekable();
                let first = paths.peek().cloned();
                let path = paths.find(|v| !v.as_str().is_some_and(|s| s.trim().is_empty()));
                if let Some(path) = path.or(first) {
                    map.insert("path".to_owned(), path);
                    out.push(
                        MediaDirectory::deserialize(Value::Object(map))
                            .map_err(D::Error::custom)?,
                    );
                }
            }
            Value::String(s) => out.push(MediaDirectory {
                path: media_directory_path(&s)?,
                read_only: false,
            }),
            _ => {}
        }
    }
    Ok(out)
}

/// A float in lax mode, for use inside collections.
#[derive(Debug, Clone, Copy)]
struct LaxFloat(f64);

impl<'de> Deserialize<'de> for LaxFloat {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        lax::float(d).map(LaxFloat)
    }
}

type Cutoffs = IndexMap<String, IndexMap<String, f64>>;

fn de_cutoffs<'de, D: Deserializer<'de>>(d: D) -> Result<Cutoffs, D::Error> {
    let raw = IndexMap::<String, IndexMap<String, LaxFloat>>::deserialize(d)?;
    Ok(raw
        .into_iter()
        .map(|(sig, cutoffs)| (sig, cutoffs.into_iter().map(|(k, v)| (k, v.0)).collect()))
        .collect())
}

// ---------------------------------------------------------------------------
// sections

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MediaDirectory {
    #[serde(serialize_with = "ser_path", deserialize_with = "de_media_path")]
    pub path: PathBuf,
    #[serde(default, deserialize_with = "lax::bool")]
    pub read_only: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HomeWidgetSetting {
    pub id: String,
    #[serde(default = "yes", deserialize_with = "lax::bool")]
    pub enabled: bool,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GeneralSettings {
    #[serde(deserialize_with = "lax::int")]
    pub port: i64,
    /// Read-only gallery mode; only the Docker environment can enable it.
    #[serde(deserialize_with = "lax::bool")]
    pub presentation_mode: bool,
    /// Face recognition and other person related features.
    #[serde(deserialize_with = "lax::bool")]
    pub enable_people: bool,
    #[serde(deserialize_with = "lax::bool")]
    pub meme_mode: bool,
    #[serde(deserialize_with = "lax::bool")]
    pub is_docker: bool,
    /// Packaged desktop executable (Python: PyInstaller `sys.frozen`).
    #[serde(deserialize_with = "lax::bool")]
    pub is_binary: bool,
    #[serde(deserialize_with = "lax::int")]
    pub person_relationship_max_nodes: i64,
    /// Write map-editor locations into the media file's EXIF data.
    #[serde(deserialize_with = "lax::bool")]
    pub write_location_to_files: bool,
    /// Takes precedence over writing GPS into originals.
    #[serde(deserialize_with = "lax::bool")]
    pub write_xmp_sidecars: bool,
    pub tinge_executable: String,
    pub domain: String,
    #[serde(serialize_with = "ser_opt_path", deserialize_with = "de_opt_path")]
    pub ffmpeg_path: Option<PathBuf>,
    #[serde(deserialize_with = "lax::int")]
    pub thumb_dir_folder_size: i64,
    /// GitHub repo (owner/name) for update checks; `None` disables them.
    pub update_check_repo: Option<String>,
    #[serde(deserialize_with = "lax::int")]
    pub update_check_cache_minutes: i64,
    #[serde(deserialize_with = "lax::float")]
    pub update_check_timeout_seconds: f64,
    /// Homepage widget visibility + order; empty means the built-in defaults.
    pub home_widgets: Vec<HomeWidgetSetting>,
    /// The active profile directory. Always re-anchored by [`AppSettings::finalize`].
    #[serde(serialize_with = "ser_path", deserialize_with = "de_path")]
    pub data_dir: PathBuf,
    #[serde(deserialize_with = "de_media_dirs")]
    pub media_dirs: Vec<MediaDirectory>,
    /// Legacy static assets dir (kept for API parity); empty until finalized.
    #[serde(serialize_with = "ser_path", deserialize_with = "de_path")]
    pub static_dir: PathBuf,
    /// OS config dir (`<base>/omoide`), the parent of the shared models dir.
    #[serde(skip)]
    pub config_dir: PathBuf,
}

impl Default for GeneralSettings {
    fn default() -> Self {
        GeneralSettings {
            port: 8123,
            presentation_mode: false,
            enable_people: true,
            meme_mode: false,
            is_docker: false,
            is_binary: false,
            person_relationship_max_nodes: 100,
            write_location_to_files: true,
            write_xmp_sidecars: false,
            tinge_executable: String::new(),
            domain: "http://localhost:8123".to_owned(),
            ffmpeg_path: None,
            thumb_dir_folder_size: 1000,
            update_check_repo: Some("EinAeffchen/Omoide".to_owned()),
            update_check_cache_minutes: 180,
            update_check_timeout_seconds: 5.0,
            home_widgets: Vec::new(),
            data_dir: PathBuf::new(),
            media_dirs: Vec::new(),
            static_dir: PathBuf::new(),
            config_dir: PathBuf::new(),
        }
    }
}

impl GeneralSettings {
    pub fn database_dir(&self) -> PathBuf {
        self.data_dir.join("database")
    }

    pub fn omoide_dir(&self) -> PathBuf {
        self.data_dir.join(".omoide")
    }

    pub fn thumb_dir(&self) -> PathBuf {
        self.omoide_dir().join("thumbnails")
    }

    /// Docker: `<data>/.omoide/models`; desktop: shared `<config>/models`.
    pub fn models_dir(&self) -> PathBuf {
        if self.is_docker {
            self.omoide_dir().join("models")
        } else {
            self.config_dir.join("models")
        }
    }

    /// The SQLite file (`<data>/database/omoide.db`).
    pub fn database_path(&self) -> PathBuf {
        self.database_dir().join("omoide.db")
    }

    /// Python's SQLAlchemy URL, reported verbatim by `GET /api/config`.
    pub fn database_url(&self) -> String {
        format!(
            "sqlite:///{}/omoide.db?cache=shared&mode=rwc&_journal_mode=WAL&_synchronous=NORMAL",
            self.database_dir().display()
        )
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScanSettings {
    #[serde(deserialize_with = "lax::bool")]
    pub auto_scan: bool,
    #[serde(deserialize_with = "lax::int")]
    pub scan_interval_minutes: i64,
    #[serde(deserialize_with = "lax::bool")]
    pub auto_clean_on_scan: bool,
    #[serde(deserialize_with = "lax::bool")]
    pub auto_cleanup_without_review: bool,
    #[serde(deserialize_with = "lax::int")]
    pub auto_cleanup_grace_hours: i64,
    #[serde(deserialize_with = "lax::bool")]
    pub auto_cluster_on_scan: bool,
    #[serde(deserialize_with = "lax::bool")]
    pub auto_rotate: bool,
    #[serde(deserialize_with = "lax::bool")]
    pub skip_thumbnails_on_scan: bool,
    /// Skip files modified within this many seconds (may still be copying in).
    #[serde(deserialize_with = "lax::int")]
    pub file_settle_seconds: i64,
    #[serde(rename = "VIDEO_SUFFIXES")]
    pub video_suffixes: Vec<String>,
    #[serde(rename = "IMAGE_SUFFIXES")]
    pub image_suffixes: Vec<String>,
}

impl Default for ScanSettings {
    fn default() -> Self {
        let s = |v: &[&str]| v.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();
        ScanSettings {
            auto_scan: false,
            scan_interval_minutes: 15,
            auto_clean_on_scan: false,
            auto_cleanup_without_review: false,
            auto_cleanup_grace_hours: 72,
            auto_cluster_on_scan: false,
            auto_rotate: true,
            skip_thumbnails_on_scan: true,
            file_settle_seconds: 60,
            video_suffixes: s(&[
                ".mp4", ".mov", ".wmv", ".avi", ".flv", ".mkv", ".webm", ".gp3", ".gif", ".ts",
                ".mpeg",
            ]),
            image_suffixes: s(&[
                ".jpg", ".jpeg", ".png", ".tiff", ".bmp", ".heic", ".heif", ".arw", ".cr2", ".cr3",
                ".nef", ".nrw", ".raf", ".dng", ".rw2", ".orf", ".pef", ".srw", ".raw",
            ]),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AiSettings {
    pub clip_model: ClipModel,
    /// Legacy scalar for the configured model. Old profiles seeded 0.80.
    #[serde(deserialize_with = "lax::float")]
    pub min_search_dist: f64,
    /// Maximum distance for "similar" images.
    #[serde(deserialize_with = "lax::float")]
    pub min_similarity_dist: f64,
    #[serde(skip_serializing_if = "IndexMap::is_empty")]
    pub search_overrides: IndexMap<ClipModel, f64>,
}

impl Default for AiSettings {
    fn default() -> Self {
        AiSettings {
            clip_model: ClipModel::RobertaBaseVitB32,
            min_search_dist: Self::LEGACY_DEFAULT,
            min_similarity_dist: 1.2,
            search_overrides: IndexMap::new(),
        }
    }
}

impl AiSettings {
    const LEGACY_DEFAULT: f64 = 0.80;

    pub fn search_override(&self, model: ClipModel) -> Option<f64> {
        self.search_overrides.get(&model).copied().or_else(|| {
            (model == self.clip_model && self.min_search_dist != Self::LEGACY_DEFAULT)
                .then_some(self.min_search_dist)
        })
    }

    pub fn set_search_override(&mut self, model: ClipModel, value: Option<f64>) {
        if model == self.clip_model {
            self.min_search_dist = Self::LEGACY_DEFAULT;
        }
        if let Some(value) = value {
            self.search_overrides.insert(model, value);
        } else {
            self.search_overrides.shift_remove(&model);
        }
    }

    /// Maximum Euclidean distance for both global and person-filtered text search.
    pub fn search_max_distance(&self, model: ClipModel) -> f64 {
        2.0 - self
            .search_override(model)
            .unwrap_or_else(|| model.search_default())
    }

    pub fn clip_model_embedding_size(&self) -> usize {
        self.clip_model.embedding_size()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TaggingSettings {
    #[serde(deserialize_with = "lax::bool")]
    pub auto_tagging: bool,
    #[serde(deserialize_with = "lax::bool")]
    pub use_default_tags: bool,
    pub custom_tags: Vec<String>,
    pub backend: TaggingBackend,
    pub photo_views: PhotoViews,
    #[serde(deserialize_with = "lax::float")]
    pub similarity_threshold: f64,
    #[serde(deserialize_with = "lax::float")]
    pub target_precision: f64,
    #[serde(deserialize_with = "lax::bool")]
    pub learn_from_feedback: bool,
    pub tag_descriptions: IndexMap<String, Vec<String>>,
    /// Calibrated cutoffs keyed by the detector's model/view/prompt signature.
    #[serde(deserialize_with = "de_cutoffs")]
    pub calibrated_thresholds: Cutoffs,
    /// Blank uses the automatically downloaded FP16 RAM++ model.
    pub ram_model_path: Option<String>,
}

impl Default for TaggingSettings {
    fn default() -> Self {
        TaggingSettings {
            auto_tagging: true,
            use_default_tags: true,
            custom_tags: Vec::new(),
            backend: TaggingBackend::Clip,
            photo_views: PhotoViews::Center,
            similarity_threshold: 0.20,
            target_precision: 0.9,
            learn_from_feedback: true,
            tag_descriptions: IndexMap::new(),
            calibrated_thresholds: IndexMap::new(),
            ram_model_path: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FaceRecognitionSettings {
    #[serde(default = "FaceClusteringPreset::unset")]
    pub preset: FaceClusteringPreset,
    /// Detector; recognition always uses buffalo_l's ArcFace model.
    pub face_detection_model: FaceDetectionModel,
    #[serde(deserialize_with = "lax::float")]
    pub face_recognition_min_confidence: f64,
    #[serde(deserialize_with = "lax::float")]
    pub existing_person_cosine_threshold: f64,
    #[serde(deserialize_with = "lax::float")]
    pub existing_person_min_cosine_margin: f64,
    #[serde(deserialize_with = "lax::float")]
    pub rerun_face_iou_dedupe_threshold: f64,
    #[serde(deserialize_with = "lax::int")]
    pub face_recognition_min_face_pixels: i64,
    #[serde(deserialize_with = "lax::bool")]
    pub face_sharpness_filter_enabled: bool,
    #[serde(deserialize_with = "lax::float")]
    pub face_sharpness_min_variance: f64,
    /// Frames per video scanned for faces (0 = all scene frames).
    #[serde(deserialize_with = "lax::int")]
    pub face_detection_max_video_frames: i64,
    #[serde(deserialize_with = "lax::int")]
    pub person_min_face_count: i64,
    #[serde(deserialize_with = "lax::int")]
    pub person_min_media_count: i64,
    #[serde(deserialize_with = "lax::float")]
    pub person_cluster_max_l2_radius: f64,
    #[serde(deserialize_with = "lax::int")]
    pub person_merge_percent_similarity: i64,
    #[serde(deserialize_with = "lax::int")]
    pub person_merge_search_k: i64,
    #[serde(deserialize_with = "lax::int")]
    pub cluster_batch_size: i64,
    #[serde(deserialize_with = "lax::float")]
    pub cluster_seed_min_det_score: f64,
    #[serde(deserialize_with = "lax::float")]
    pub cluster_seed_min_frontality: f64,
    #[serde(deserialize_with = "lax::int")]
    pub person_matching_max_prototypes: i64,
    #[serde(deserialize_with = "lax::float")]
    pub cw_threshold: f64,
    #[serde(deserialize_with = "lax::int")]
    pub cw_iterations: i64,
    #[serde(deserialize_with = "lax::int")]
    pub cw_k_neighbors: i64,
    #[serde(deserialize_with = "lax::float")]
    pub cw_min_member_similarity: f64,
    #[serde(deserialize_with = "lax::int")]
    pub hdbscan_min_cluster_size: i64,
    #[serde(deserialize_with = "lax::int")]
    pub hdbscan_min_samples: i64,
    /// `eom`, or `leaf` for finer clusters.
    pub hdbscan_cluster_selection_method: String,
    #[serde(deserialize_with = "lax::float")]
    pub hdbscan_cluster_selection_epsilon: f64,
    #[serde(deserialize_with = "lax::float")]
    pub hdbscan_min_membership_probability: f64,
}

impl Default for FaceRecognitionSettings {
    /// Legacy defaults used when an existing file omits face settings.
    fn default() -> Self {
        FaceRecognitionSettings {
            preset: FaceClusteringPreset::Custom,
            face_detection_model: FaceDetectionModel::BuffaloL,
            face_recognition_min_confidence: 0.5,
            existing_person_cosine_threshold: 0.62,
            existing_person_min_cosine_margin: 0.05,
            rerun_face_iou_dedupe_threshold: 0.70,
            face_recognition_min_face_pixels: 1600,
            face_sharpness_filter_enabled: false,
            face_sharpness_min_variance: 30.0,
            face_detection_max_video_frames: 15,
            person_min_face_count: 2,
            person_min_media_count: 2,
            person_cluster_max_l2_radius: 1.04,
            person_merge_percent_similarity: 80,
            person_merge_search_k: 20,
            cluster_batch_size: 15000,
            cluster_seed_min_det_score: 0.55,
            cluster_seed_min_frontality: 0.25,
            person_matching_max_prototypes: 3,
            cw_threshold: 0.62,
            cw_iterations: 20,
            cw_k_neighbors: 10,
            cw_min_member_similarity: 0.45,
            hdbscan_min_cluster_size: 6,
            hdbscan_min_samples: 10,
            hdbscan_cluster_selection_method: "eom".to_owned(),
            hdbscan_cluster_selection_epsilon: 0.10,
            hdbscan_min_membership_probability: 0.20,
        }
    }
}

/// One entry of `FACE_RECOGNITION_PRESETS`.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct PresetValues {
    pub face_recognition_min_confidence: f64,
    pub existing_person_cosine_threshold: f64,
    pub existing_person_min_cosine_margin: f64,
    pub rerun_face_iou_dedupe_threshold: f64,
    pub face_recognition_min_face_pixels: i64,
    pub person_min_face_count: i64,
    pub person_min_media_count: i64,
    pub person_merge_search_k: i64,
    pub person_cluster_max_l2_radius: f64,
    /// Python stores NORMAL's radius as the int `1`, so it is compared exactly.
    #[serde(skip)]
    radius_is_int: bool,
    pub person_merge_percent_similarity: i64,
    pub cluster_batch_size: i64,
    pub cluster_seed_min_det_score: f64,
    pub cluster_seed_min_frontality: f64,
    pub person_matching_max_prototypes: i64,
    pub hdbscan_min_cluster_size: i64,
    pub hdbscan_min_samples: i64,
    pub hdbscan_cluster_selection_method: &'static str,
    pub hdbscan_cluster_selection_epsilon: f64,
    pub hdbscan_min_membership_probability: f64,
    pub cw_threshold: f64,
    pub cw_k_neighbors: i64,
    pub cw_iterations: i64,
    pub cw_min_member_similarity: f64,
}

/// `FACE_RECOGNITION_PRESETS`, in Python's iteration order (inference picks the first match).
pub const FACE_RECOGNITION_PRESETS: [(FaceClusteringPreset, PresetValues); 3] = [
    (
        FaceClusteringPreset::Strict,
        PresetValues {
            face_recognition_min_confidence: 0.6,
            existing_person_cosine_threshold: 0.68,
            existing_person_min_cosine_margin: 0.07,
            rerun_face_iou_dedupe_threshold: 0.70,
            face_recognition_min_face_pixels: 1600,
            person_min_face_count: 3,
            person_min_media_count: 2,
            person_merge_search_k: 30,
            person_cluster_max_l2_radius: 0.95,
            radius_is_int: false,
            person_merge_percent_similarity: 78,
            cluster_batch_size: 15000,
            cluster_seed_min_det_score: 0.65,
            cluster_seed_min_frontality: 0.35,
            person_matching_max_prototypes: 3,
            hdbscan_min_cluster_size: 6,
            hdbscan_min_samples: 12,
            hdbscan_cluster_selection_method: "eom",
            hdbscan_cluster_selection_epsilon: 0.07,
            hdbscan_min_membership_probability: 0.40,
            cw_threshold: 0.70,
            cw_k_neighbors: 10,
            cw_iterations: 20,
            cw_min_member_similarity: 0.55,
        },
    ),
    (
        FaceClusteringPreset::Normal,
        PresetValues {
            face_recognition_min_confidence: 0.5,
            existing_person_cosine_threshold: 0.62,
            existing_person_min_cosine_margin: 0.05,
            rerun_face_iou_dedupe_threshold: 0.70,
            face_recognition_min_face_pixels: 1600,
            person_min_face_count: 2,
            person_min_media_count: 2,
            person_merge_search_k: 40,
            person_cluster_max_l2_radius: 1.0,
            radius_is_int: true,
            person_merge_percent_similarity: 72,
            cluster_batch_size: 15000,
            cluster_seed_min_det_score: 0.60,
            cluster_seed_min_frontality: 0.30,
            person_matching_max_prototypes: 3,
            hdbscan_min_cluster_size: 6,
            hdbscan_min_samples: 10,
            hdbscan_cluster_selection_method: "eom",
            hdbscan_cluster_selection_epsilon: 0.10,
            hdbscan_min_membership_probability: 0.30,
            cw_threshold: 0.65,
            cw_k_neighbors: 10,
            cw_iterations: 20,
            cw_min_member_similarity: 0.50,
        },
    ),
    (
        FaceClusteringPreset::Loose,
        PresetValues {
            face_recognition_min_confidence: 0.4,
            existing_person_cosine_threshold: 0.56,
            existing_person_min_cosine_margin: 0.03,
            rerun_face_iou_dedupe_threshold: 0.70,
            face_recognition_min_face_pixels: 1200,
            person_min_face_count: 2,
            person_min_media_count: 2,
            person_merge_search_k: 50,
            person_cluster_max_l2_radius: 1.04,
            radius_is_int: false,
            person_merge_percent_similarity: 68,
            cluster_batch_size: 15000,
            cluster_seed_min_det_score: 0.55,
            cluster_seed_min_frontality: 0.25,
            person_matching_max_prototypes: 3,
            hdbscan_min_cluster_size: 4,
            hdbscan_min_samples: 4,
            hdbscan_cluster_selection_method: "eom",
            hdbscan_cluster_selection_epsilon: 0.11,
            hdbscan_min_membership_probability: 0.20,
            cw_threshold: 0.62,
            cw_k_neighbors: 10,
            cw_iterations: 20,
            cw_min_member_similarity: 0.45,
        },
    ),
];

/// `math.isclose(a, b, rel_tol=1e-4, abs_tol=1e-4)`.
fn isclose(a: f64, b: f64) -> bool {
    a == b || (a - b).abs() <= (1e-4 * a.abs().max(b.abs())).max(1e-4)
}

impl FaceRecognitionSettings {
    pub fn preset_values(preset: FaceClusteringPreset) -> Option<PresetValues> {
        FACE_RECOGNITION_PRESETS
            .iter()
            .find(|(p, _)| *p == preset)
            .map(|(_, v)| *v)
    }

    /// `model_post_init`: infer an absent preset, otherwise apply a named one.
    pub(crate) fn resolve_preset(&mut self) {
        match self.preset {
            FaceClusteringPreset::Unset => self.preset = self.infer_preset(),
            FaceClusteringPreset::Custom => {}
            preset => match Self::preset_values(preset) {
                Some(v) => self.apply(&v),
                None => self.preset = FaceClusteringPreset::Custom,
            },
        }
    }

    fn infer_preset(&self) -> FaceClusteringPreset {
        FACE_RECOGNITION_PRESETS
            .iter()
            .find(|(_, v)| self.matches(v))
            .map_or(FaceClusteringPreset::Custom, |(p, _)| *p)
    }

    fn apply(&mut self, v: &PresetValues) {
        self.face_recognition_min_confidence = v.face_recognition_min_confidence;
        self.existing_person_cosine_threshold = v.existing_person_cosine_threshold;
        self.existing_person_min_cosine_margin = v.existing_person_min_cosine_margin;
        self.rerun_face_iou_dedupe_threshold = v.rerun_face_iou_dedupe_threshold;
        self.face_recognition_min_face_pixels = v.face_recognition_min_face_pixels;
        self.person_min_face_count = v.person_min_face_count;
        self.person_min_media_count = v.person_min_media_count;
        self.person_merge_search_k = v.person_merge_search_k;
        self.person_cluster_max_l2_radius = v.person_cluster_max_l2_radius;
        self.person_merge_percent_similarity = v.person_merge_percent_similarity;
        self.cluster_batch_size = v.cluster_batch_size;
        self.cluster_seed_min_det_score = v.cluster_seed_min_det_score;
        self.cluster_seed_min_frontality = v.cluster_seed_min_frontality;
        self.person_matching_max_prototypes = v.person_matching_max_prototypes;
        self.hdbscan_min_cluster_size = v.hdbscan_min_cluster_size;
        self.hdbscan_min_samples = v.hdbscan_min_samples;
        self.hdbscan_cluster_selection_method = v.hdbscan_cluster_selection_method.to_owned();
        self.hdbscan_cluster_selection_epsilon = v.hdbscan_cluster_selection_epsilon;
        self.hdbscan_min_membership_probability = v.hdbscan_min_membership_probability;
        self.cw_threshold = v.cw_threshold;
        self.cw_k_neighbors = v.cw_k_neighbors;
        self.cw_iterations = v.cw_iterations;
        self.cw_min_member_similarity = v.cw_min_member_similarity;
    }

    fn matches(&self, v: &PresetValues) -> bool {
        let radius_ok = if v.radius_is_int {
            self.person_cluster_max_l2_radius == v.person_cluster_max_l2_radius
        } else {
            isclose(
                self.person_cluster_max_l2_radius,
                v.person_cluster_max_l2_radius,
            )
        };
        radius_ok
            && isclose(
                self.face_recognition_min_confidence,
                v.face_recognition_min_confidence,
            )
            && isclose(
                self.existing_person_cosine_threshold,
                v.existing_person_cosine_threshold,
            )
            && isclose(
                self.existing_person_min_cosine_margin,
                v.existing_person_min_cosine_margin,
            )
            && isclose(
                self.rerun_face_iou_dedupe_threshold,
                v.rerun_face_iou_dedupe_threshold,
            )
            && self.face_recognition_min_face_pixels == v.face_recognition_min_face_pixels
            && self.person_min_face_count == v.person_min_face_count
            && self.person_min_media_count == v.person_min_media_count
            && self.person_merge_search_k == v.person_merge_search_k
            && self.person_merge_percent_similarity == v.person_merge_percent_similarity
            && self.cluster_batch_size == v.cluster_batch_size
            && isclose(
                self.cluster_seed_min_det_score,
                v.cluster_seed_min_det_score,
            )
            && isclose(
                self.cluster_seed_min_frontality,
                v.cluster_seed_min_frontality,
            )
            && self.person_matching_max_prototypes == v.person_matching_max_prototypes
            && self.hdbscan_min_cluster_size == v.hdbscan_min_cluster_size
            && self.hdbscan_min_samples == v.hdbscan_min_samples
            && self.hdbscan_cluster_selection_method == v.hdbscan_cluster_selection_method
            && isclose(
                self.hdbscan_cluster_selection_epsilon,
                v.hdbscan_cluster_selection_epsilon,
            )
            && isclose(
                self.hdbscan_min_membership_probability,
                v.hdbscan_min_membership_probability,
            )
            && isclose(self.cw_threshold, v.cw_threshold)
            && self.cw_k_neighbors == v.cw_k_neighbors
            && self.cw_iterations == v.cw_iterations
            && isclose(self.cw_min_member_similarity, v.cw_min_member_similarity)
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DuplicateSettings {
    pub duplicate_auto_handling: DuplicateHandlingRule,
    pub duplicate_auto_keep_rule: DuplicateKeepRule,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EventSettings {
    #[serde(deserialize_with = "lax::bool")]
    pub events_enabled: bool,
    #[serde(deserialize_with = "lax::float")]
    pub event_gap_hours: f64,
    #[serde(deserialize_with = "lax::int")]
    pub event_min_media: i64,
    #[serde(deserialize_with = "lax::bool")]
    pub preserve_renamed_on_rebuild: bool,
}

impl Default for EventSettings {
    fn default() -> Self {
        EventSettings {
            events_enabled: true,
            event_gap_hours: 6.0,
            event_min_media: 3,
            preserve_renamed_on_rebuild: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VideoSettings {
    #[serde(deserialize_with = "lax::bool")]
    pub auto_scene_detection: bool,
    #[serde(deserialize_with = "lax::int")]
    pub max_frames_per_video: i64,
    #[serde(deserialize_with = "lax::int")]
    pub scene_detection_frame_skip: i64,
    #[serde(deserialize_with = "lax::bool")]
    pub convert_on_the_fly: bool,
    pub auto_convert: VideoConversionMode,
}

impl Default for VideoSettings {
    fn default() -> Self {
        VideoSettings {
            auto_scene_detection: true,
            max_frames_per_video: 30,
            scene_detection_frame_skip: 2,
            convert_on_the_fly: false,
            auto_convert: VideoConversionMode::Off,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ContentProcessorSettings {
    #[serde(deserialize_with = "lax::bool")]
    pub exif_processor_active: bool,
    #[serde(deserialize_with = "lax::bool")]
    pub face_processor_active: bool,
    #[serde(deserialize_with = "lax::bool")]
    pub image_embedding_processor_active: bool,
    #[serde(deserialize_with = "lax::bool")]
    pub blur_processor_active: bool,
    #[serde(deserialize_with = "lax::int")]
    pub media_batch_size: i64,
    /// GPU when available (DirectML / CUDA / CoreML), CPU fallback.
    #[serde(deserialize_with = "lax::bool")]
    pub prefer_gpu: bool,
    #[serde(deserialize_with = "lax::int")]
    pub embedding_batch_size: i64,
}

impl Default for ContentProcessorSettings {
    fn default() -> Self {
        ContentProcessorSettings {
            exif_processor_active: true,
            face_processor_active: true,
            image_embedding_processor_active: true,
            blur_processor_active: true,
            media_batch_size: 125,
            prefer_gpu: true,
            embedding_batch_size: 16,
        }
    }
}

// ---------------------------------------------------------------------------
// AppSettings

/// The whole `config.yaml`. Deserializing runs the pydantic validators; call
/// [`AppSettings::finalize`] afterwards to apply the runtime environment.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(try_from = "RawAppSettings")]
pub struct AppSettings {
    pub general: GeneralSettings,
    pub scan: ScanSettings,
    pub ai: AiSettings,
    pub tagging: TaggingSettings,
    pub face_recognition: FaceRecognitionSettings,
    pub duplicates: DuplicateSettings,
    pub events: EventSettings,
    pub video: VideoSettings,
    pub processors: ContentProcessorSettings,
}

impl AppSettings {
    /// New profiles start with the named, balanced preset. Existing profiles
    /// still use the legacy field defaults when deserializing missing settings.
    pub fn new_profile_defaults() -> Self {
        let mut settings = Self::default();
        settings.face_recognition.preset = FaceClusteringPreset::Normal;
        settings.face_recognition.resolve_preset();
        settings
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawAppSettings {
    #[serde(deserialize_with = "section")]
    general: GeneralSettings,
    #[serde(deserialize_with = "section")]
    scan: ScanSettings,
    #[serde(deserialize_with = "section")]
    ai: AiSettings,
    #[serde(deserialize_with = "section")]
    tagging: TaggingSettings,
    #[serde(deserialize_with = "section")]
    face_recognition: FaceRecognitionSettings,
    #[serde(deserialize_with = "section")]
    duplicates: DuplicateSettings,
    #[serde(deserialize_with = "section")]
    events: EventSettings,
    #[serde(deserialize_with = "section")]
    video: VideoSettings,
    #[serde(deserialize_with = "section")]
    processors: ContentProcessorSettings,
}

/// A settings section must be a mapping: unlike pydantic, serde would accept
/// `null` (and YAML's empty value) as an all-defaults struct.
fn section<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    use serde::de::Error;
    match serde_norway::Value::deserialize(d)? {
        v @ serde_norway::Value::Mapping(_) => {
            serde_norway::from_value(v).map_err(D::Error::custom)
        }
        other => Err(D::Error::custom(format!(
            "a settings section must be a mapping, got {other:?}"
        ))),
    }
}

/// A value rejected by a model validator.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("{field}: {message}")]
pub struct ValidationError {
    pub field: &'static str,
    pub message: String,
}

fn check_range(field: &'static str, v: f64, lo: f64, hi: f64) -> Result<(), ValidationError> {
    if v >= lo && v <= hi {
        Ok(())
    } else {
        Err(ValidationError {
            field,
            message: format!("{v} is not between {lo} and {hi}"),
        })
    }
}

impl TryFrom<RawAppSettings> for AppSettings {
    type Error = ValidationError;

    fn try_from(raw: RawAppSettings) -> Result<Self, ValidationError> {
        let RawAppSettings {
            general,
            mut scan,
            ai,
            mut tagging,
            mut face_recognition,
            duplicates,
            events,
            video,
            processors,
        } = raw;

        check_range("ai.min_search_dist", ai.min_search_dist, 0.0, 2.0)?;
        for &value in ai.search_overrides.values() {
            check_range("ai.search_overrides", value, 0.0, 2.0)?;
        }
        check_range(
            "tagging.similarity_threshold",
            tagging.similarity_threshold,
            0.0,
            1.0,
        )?;
        check_range(
            "tagging.target_precision",
            tagging.target_precision,
            0.5,
            1.0,
        )?;
        check_range(
            "face_recognition.rerun_face_iou_dedupe_threshold",
            face_recognition.rerun_face_iou_dedupe_threshold,
            0.0,
            1.0,
        )?;

        // TaggingSettings._validate_calibrated_thresholds
        for cutoffs in tagging.calibrated_thresholds.values() {
            if cutoffs
                .values()
                .any(|c| !c.is_finite() || !(-1.0..=1.0).contains(c))
            {
                return Err(ValidationError {
                    field: "tagging.calibrated_thresholds",
                    message: "Tag cutoffs must be finite similarities between -1 and 1".into(),
                });
            }
        }
        tagging.calibrated_thresholds = tagging
            .calibrated_thresholds
            .into_iter()
            .map(|(sig, cutoffs)| {
                let normalized = cutoffs
                    .into_iter()
                    .map(|(name, c)| (name.trim().to_lowercase(), c))
                    .collect();
                (sig, normalized)
            })
            .collect();

        // ScanSettings._include_raw_formats
        let mut suffixes: Vec<String> = Vec::with_capacity(scan.image_suffixes.len() + 12);
        for s in scan
            .image_suffixes
            .drain(..)
            .chain(RAW_SUFFIXES.iter().map(|s| (*s).to_owned()))
        {
            if !suffixes.contains(&s) {
                suffixes.push(s);
            }
        }
        scan.image_suffixes = suffixes;

        face_recognition.resolve_preset();

        Ok(AppSettings {
            general,
            scan,
            ai,
            tagging,
            face_recognition,
            duplicates,
            events,
            video,
            processors,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_defaults_keep_custom_preset() {
        assert_eq!(
            FaceRecognitionSettings::default().preset,
            FaceClusteringPreset::Custom
        );
    }

    #[test]
    fn explicit_preset_overrides_fields() {
        let s: AppSettings = serde_json::from_value(serde_json::json!({
            "face_recognition": {"preset": "strict", "cw_threshold": 0.1}
        }))
        .unwrap();
        assert_eq!(s.face_recognition.cw_threshold, 0.70);
        assert_eq!(s.face_recognition.preset, FaceClusteringPreset::Strict);
    }

    #[test]
    fn search_defaults_and_overrides_follow_the_active_index() {
        let base = ClipModel::RobertaBaseVitB32;
        let other = ClipModel::VitB32;
        let mut ai = AiSettings::default();
        assert_eq!(ai.search_max_distance(base), 1.30);
        ai.min_search_dist = 0.68;
        assert!((ai.search_max_distance(base) - 1.32).abs() < 1e-9);
        assert_eq!(ai.search_max_distance(other), 1.24);
        ai.set_search_override(other, Some(0.80));
        ai.set_search_override(base, None);
        let restored: AiSettings =
            serde_norway::from_str(&serde_norway::to_string(&ai).unwrap()).unwrap();
        assert_eq!(restored.search_override(other), Some(0.80));
        assert_eq!(restored.search_override(base), None);
        assert!(
            serde_json::from_value::<AppSettings>(serde_json::json!({
                "ai":{"search_overrides":{"ViT-B-32":2.1}}
            }))
            .is_err()
        );
    }

    #[test]
    fn clip_model_parsing() {
        assert_eq!(ClipModel::parse("vit-b-32"), Some(ClipModel::VitB32));
        assert_eq!(
            ClipModel::parse("convnext_base_w"),
            Some(ClipModel::RobertaBaseVitB32)
        );
        assert_eq!(ClipModel::parse("RN50"), None);
    }
}
