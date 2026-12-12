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
            "Cluster All Persons"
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
            Self::Faces => "Face Detection",
            Self::Embeddings => "Image Embeddings",
            Self::Tags => "Auto Tags",
            Self::Blur => "Blur Score",
            Self::Exif => "EXIF Data",
        }
    }
}

pub fn task_label(key: &str) -> &str {
    match key {
        "scan" => "Scan for New Files",
        "process_media" => "Process Unindexed Media",
        "clean_missing_files" => "Remove Missing Records",
        "cluster_persons" => "Cluster Persons",
        "find_duplicates" => "Find Duplicates",
        "compute_blur_scores" => "Score Blur",
        "run_processor" => "Run Processor",
        "run_processor_for_media" => "Rerun Processors (Selection)",
        "auto_tag_custom" => "Apply New Custom Tags",
        "backfill_face_timestamps" => "Backfill Face Timestamps",
        "backfill_face_quality" => "Rate Face Quality",
        "build_events" => "Cluster Events",
        "geocode_places" => "Geocode Places",
        "export_person_media" => "Export Person Media",
        "convert_media" => "Convert Video",
        "convert_videos" => "Convert Unplayable Videos",
        other => other,
    }
}
pub fn step_label(key: &str) -> &str {
    match key {
        "clustering_batches" => "Preparing clustering batches",
        "clustering_batch" | "clustering_unassigned" => "Clustering faces",
        "merging_similar_persons" => "Merging similar people",
        "matching_known_persons" => "Matching faces to known people",
        "backfilling_face_quality" => "Rating face quality",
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
