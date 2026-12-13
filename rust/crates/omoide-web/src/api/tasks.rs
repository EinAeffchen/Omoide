//! Background task routes, shared by the shell and later page actions.
use super::{ApiClient, ApiError, Method, Query};
use omoide_types::{ProcessingTask, ProcessingTaskRead, TaskFailure};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Job {
    Scan,
    ProcessMedia,
    CleanMissingFiles,
    ClusterPersons,
    FindDuplicates,
    BackfillFaceTimestamps,
    BackfillFaceQuality,
}
impl Job {
    pub const ALL: [Self; 7] = [
        Self::Scan,
        Self::ProcessMedia,
        Self::CleanMissingFiles,
        Self::ClusterPersons,
        Self::FindDuplicates,
        Self::BackfillFaceTimestamps,
        Self::BackfillFaceQuality,
    ];
    pub fn key(self) -> &'static str {
        match self {
            Self::Scan => "scan",
            Self::ProcessMedia => "process_media",
            Self::CleanMissingFiles => "clean_missing_files",
            Self::ClusterPersons => "cluster_persons",
            Self::FindDuplicates => "find_duplicates",
            Self::BackfillFaceTimestamps => "backfill_face_timestamps",
            Self::BackfillFaceQuality => "backfill_face_quality",
        }
    }
    pub fn needs_people(self) -> bool {
        matches!(
            self,
            Self::ClusterPersons | Self::BackfillFaceTimestamps | Self::BackfillFaceQuality
        )
    }
    pub fn action_label(self) -> &'static str {
        if self == Self::ClusterPersons {
            crate::i18n::text("Cluster All Persons")
        } else {
            task_label(self.key())
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Processor {
    Faces,
    Embeddings,
    Tags,
    Blur,
    Exif,
}
impl Processor {
    pub const ALL: [Self; 5] = [
        Self::Faces,
        Self::Embeddings,
        Self::Tags,
        Self::Blur,
        Self::Exif,
    ];
    pub fn key(self) -> &'static str {
        match self {
            Self::Faces => "faces",
            Self::Embeddings => "embedding_extractor",
            Self::Tags => "auto_tagger",
            Self::Blur => "blur",
            Self::Exif => "exif",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Faces => crate::i18n::text("Face Detection"),
            Self::Embeddings => crate::i18n::text("Image Embeddings"),
            Self::Tags => crate::i18n::text("Auto Tags"),
            Self::Blur => crate::i18n::text("Blur Score"),
            Self::Exif => crate::i18n::text("EXIF Data"),
        }
    }
}

pub fn task_label(key: &str) -> &str {
    match key {
        "rebuild_clip_index" => crate::i18n::text("Build CLIP index"),
        "scan" => crate::i18n::text("Scan for New Files"),
        "process_media" => crate::i18n::text("Process Unindexed Media"),
        "clean_missing_files" => crate::i18n::text("Remove Missing Records"),
        "cluster_persons" => crate::i18n::text("Cluster Persons"),
        "find_duplicates" => crate::i18n::text("Find Duplicates"),
        "compute_blur_scores" => crate::i18n::text("Score Blur"),
        "run_processor" => crate::i18n::text("Run Processor"),
        "run_processor_for_media" => crate::i18n::text("Rerun Processors (Selection)"),
        "auto_tag_custom" => crate::i18n::text("Apply New Custom Tags"),
        "backfill_face_timestamps" => crate::i18n::text("Backfill Face Timestamps"),
        "backfill_face_quality" => crate::i18n::text("Rate Face Quality"),
        "build_events" => crate::i18n::text("Cluster Events"),
        "geocode_places" => crate::i18n::text("Geocode Places"),
        "export_person_media" => crate::i18n::text("Export Person Media"),
        "convert_media" => crate::i18n::text("Convert Video"),
        "convert_videos" => crate::i18n::text("Convert Unplayable Videos"),
        other => other,
    }
}
pub fn step_label(key: &str) -> &str {
    match key {
        "rebuild_clip_index" => crate::i18n::text("Embedding media and scenes"),
        "clustering_batches" => crate::i18n::text("Preparing clustering batches"),
        "clustering_batch" | "clustering_unassigned" => crate::i18n::text("Clustering faces"),
        "merging_similar_persons" => crate::i18n::text("Merging similar people"),
        "matching_known_persons" => crate::i18n::text("Matching faces to known people"),
        "backfilling_face_quality" => crate::i18n::text("Rating face quality"),
        other => other,
    }
}

fn segment(value: &str) -> String {
    form_urlencoded::byte_serialize(value.as_bytes())
        .collect::<String>()
        .replace('+', "%20")
}
impl ApiClient {
    pub async fn active_tasks(
        &self,
        signal: Option<web_sys::AbortSignal>,
    ) -> Result<Vec<ProcessingTaskRead>, ApiError> {
        self.request(Method::Get, "/api/tasks/active")
            .abort_signal(signal)
            .read()
            .await
    }
    pub async fn completed_tasks(
        &self,
        signal: Option<web_sys::AbortSignal>,
    ) -> Result<Vec<ProcessingTaskRead>, ApiError> {
        self.request(Method::Get, "/api/tasks/completed")
            .abort_signal(signal)
            .read()
            .await
    }
    pub async fn task(
        &self,
        id: &str,
        signal: Option<web_sys::AbortSignal>,
    ) -> Result<ProcessingTaskRead, ApiError> {
        self.request(Method::Get, &format!("/api/tasks/{}", segment(id)))
            .abort_signal(signal)
            .read()
            .await
    }
    pub async fn task_failures(
        &self,
        id: &str,
        signal: Option<web_sys::AbortSignal>,
    ) -> Result<Vec<TaskFailure>, ApiError> {
        self.request(Method::Get, &format!("/api/tasks/{}/failures", segment(id)))
            .abort_signal(signal)
            .read()
            .await
    }
    pub async fn start_job(&self, job: Job) -> Result<ProcessingTask, ApiError> {
        self.request(Method::Post, &format!("/api/tasks/{}", job.key()))
            .read()
            .await
    }
    pub async fn run_processor(
        &self,
        processor: Processor,
        force: bool,
    ) -> Result<ProcessingTask, ApiError> {
        self.request(
            Method::Post,
            &format!("/api/tasks/run_processor/{}", processor.key()),
        )
        .query(Query::default().push("force", force))
        .read()
        .await
    }
    pub async fn cancel_task(&self, id: &str) -> Result<(), ApiError> {
        self.request(Method::Post, &format!("/api/tasks/{}/cancel", segment(id)))
            .send::<serde_json::Value>()
            .await
            .map(|_| ())
    }
    pub async fn pause_task(&self, id: &str) -> Result<(), ApiError> {
        self.request(Method::Post, &format!("/api/tasks/{}/pause", segment(id)))
            .send::<serde_json::Value>()
            .await
            .map(|_| ())
    }
    pub async fn resume_task(&self, id: &str) -> Result<(), ApiError> {
        self.request(Method::Post, &format!("/api/tasks/{}/resume", segment(id)))
            .send::<serde_json::Value>()
            .await
            .map(|_| ())
    }
}
