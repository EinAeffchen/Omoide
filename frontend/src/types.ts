/** How unplayable videos are converted ("off" = not automatically). */
export type VideoConversionMode = "off" | "keep_original" | "replace_original";

/** Sort orders offered for a person's detected faces. */
export type FacesSortBy = "id_desc" | "date_desc" | "date_asc";

export interface Media {
  id: number;
  path: string;
  filename: string;
  size: number;
  duration?: number;
  width?: number;
  height?: number;
  views: number;
  inserted_at: string;
  tags: Tag[];
  faces: Face[];
  thumbnail_path?: string | null;
  extracted_scenes: boolean;
  is_favorite: boolean;
  rating?: number | null;
  label?: string | null;
  title?: string | null;
  description?: string | null;
  derived_from_id?: number | null;
}

export interface MediaFolderPreview {
  id: number;
  path: string;
  filename: string;
  thumbnail_path?: string | null;
}

export interface MediaFolderEntry {
  path: string;
  name: string;
  parent_path?: string | null;
  depth: number;
  media_count: number;
  subfolder_count: number;
  previews: MediaFolderPreview[];
}

export interface MediaFolderBreadcrumb {
  name: string;
  path?: string | null;
}

export interface MediaFolderListing {
  current_path?: string | null;
  parent_path?: string | null;
  depth: number;
  direct_media_count: number;
  folders: MediaFolderEntry[];
  breadcrumbs: MediaFolderBreadcrumb[];
}

export interface ProfileFace {
  id: number;
  thumbnail_path?: string;
  media_id?: number;
}

export interface PersonReadSimple {
  id: number;
  name?: string;
  profile_face?: ProfileFace | null;
  appearance_count?: number;
  is_favorite?: boolean;
}

export interface CombinedMediaSearchResult {
  persons: PersonReadSimple[];
  media: MediaPreview[];
  next_cursor: string | null;
}

export interface Tag {
  id: number;
  name: string;
  media: Media[];
  persons: Person[];
}

export interface Person {
  id: number;
  name?: string;
  tags: Tag[];
  appearance_count: number;
  profile_face_id?: number;
  profile_face?: Face;
  is_favorite?: boolean;
}

export interface Face {
  id: number;
  media_id: number;
  person_id?: number;
  thumbnail_path: string;
  similarity?: number;
  person?: Person;
  timestamp?: number;
}
export interface PersonRelationshipNode {
  id: number;
  name?: string | null;
  profile_thumbnail?: string | null;
  depth: number;
}

export interface PersonRelationshipEdge {
  source: number;
  target: number;
  weight: number;
}

export interface PersonRelationshipGraph {
  nodes: PersonRelationshipNode[];
  edges: PersonRelationshipEdge[];
  root_id: number;
  max_depth: number;
}
export interface FaceRead {
  id: number;
  media_id: number;
  thumbnail_path: string;
  similarity?: number;
}

export interface SceneSearchResult {
  scene_id: number;
  media_id: number;
  media_filename: string;
  media_thumbnail_path?: string | null;
  scene_thumbnail_path?: string | null;
  start_time: number;
  end_time?: number | null;
  distance: number;
}

export interface MediaDetail {
  media: Media;
  persons: Person[];
  orphans: Face[];
  /** A browser-playable copy exists at /api/media/{id}/converted. */
  converted_available?: boolean;
  tinge_available?: boolean;
}

export type TaskType =
  | "process_media"
  | "clean_missing_files"
  | "cluster_persons"
  | "scan"
  | "find_duplicates"
  | "generate_hashes"
  | "compute_blur_scores"
  | "run_processor"
  | "run_processor_for_media"
  | "auto_tag_custom"
  | "backfill_face_timestamps"
  | "backfill_face_quality"
  | "build_events"
  | "geocode_places"
  | "export_person_media"
  | "convert_media"
  | "convert_videos";
export type TaskStatus =
  | "pending"
  | "running"
  | "completed"
  | "cancelled"
  | "failed";

export interface MemoryGroup {
  year: number;
  items: Media[];
}

export interface HighlightYear {
  year: number;
  count: number;
}

export interface CameraCount {
  make?: string | null;
  model?: string | null;
  count: number;
}

export interface LibraryStats {
  totals: {
    media: number;
    images: number;
    videos: number;
    favorites: number;
    size_bytes: number;
    video_seconds: number;
    with_gps: number;
    persons: number;
    faces: number;
    tags: number;
    albums: number;
    events: number;
  };
  per_year: { year: number; images: number; videos: number }[];
  per_month: { month: string; count: number }[];
  cameras: CameraCount[];
  top_tags: { id: number; name: string; count: number }[];
  top_people: { id: number; name?: string | null; count: number }[];
}

export interface Album {
  id: number;
  name: string;
  description?: string | null;
  created_at: string;
  media_count: number;
  cover_thumbnail?: string | null;
}

export interface EventItem {
  id: number;
  title?: string | null;
  start_at: string;
  end_at: string;
  media_count: number;
  cover_thumbnail?: string | null;
}

export interface EventPage {
  items: EventItem[];
  next_cursor: string | null;
}

export interface PlaceCity {
  city: string;
  count: number;
  cover_thumbnail?: string | null;
}

export interface PlaceCountry {
  country: string;
  count: number;
  cities: PlaceCity[];
}

export interface Task {
  id: string;
  task_type: TaskType;
  status: TaskStatus;
  total: number;
  processed: number;
  current_item?: string;
  current_step?: string;
  failure_count?: number;
  merge_total?: number;
  merge_processed?: number;
  merge_pending?: number;
}

export interface TaskFailure {
  path: string;
  reason: string;
}

export interface SimilarPersonWithDetails {
  id: number;
  name?: string;
  similarity: number;
  thumbnail?: string;
}

export interface SimilarPerson {
  id: number;
  name?: string;
  similarity: number;
  thumbnail?: string;
}

export interface MediaPreview {
  id: number;
  filename: string;
  path: string;
  size: number;
  thumbnail_path?: string | null;
  duration?: number;
  width?: number;
  height?: number;
  views: number;
  inserted_at: string;
  is_favorite: boolean;
}

export interface MediaDuplicate extends MediaPreview {
  size: number;
  path: string;
}

export interface DuplicateGroup {
  id: number;
  items: MediaDuplicate[];
  group_id: number;
}

export interface DuplicateTypeSummary {
  type: "image" | "video";
  items: number;
  groups: number;
  size_bytes: number;
}

export interface DuplicateFolderStat {
  folder: string;
  items: number;
  groups: number;
  size_bytes: number;
}

export interface DuplicateStats {
  total_groups: number;
  total_items: number;
  total_size_bytes: number;
  total_reclaimable_bytes: number;
  type_breakdown: DuplicateTypeSummary[];
  top_folders: DuplicateFolderStat[];
}

export interface PersonInScene {
  id: number;
  name: string | null;
  profile_face_id: number | null;
  profile_thumbnail: string | null;
}

export interface SceneRead {
  id: number;
  start_time: number;
  end_time: number;
  thumbnail_path: string | null;
  description: string | null;
  persons: PersonInScene[];
}

export interface MediaLocation {
  id: number;
  latitude: number;
  longitude: number;
  thumbnail: string;
}

export interface CursorPage<T> {
  items: T[];
  next_cursor: string | null;
}

export interface MissingGeoMedia extends MediaPreview {
  /** Why a location cannot be written into the file; null when it can. */
  write_block_reason: string | null;
}

export type MissingGeoSort = "latest" | "newest" | "oldest" | "path";

export type FolderWriteStatus = "writable" | "blocked" | "mixed";

export interface MissingGeoFolder {
  /** Forward-slash path, passed back as the `folder` filter. */
  path: string;
  name: string;
  /** 0 for a configured media directory. */
  depth: number;
  /** Un-located media in this folder and its subfolders. */
  media_count: number;
  /** null when locations are only stored in the database. */
  write_status: FolderWriteStatus | null;
  write_block_reason: string | null;
}

export interface MissingGeoFolders {
  folders: MissingGeoFolder[];
  write_to_files: boolean;
}

export interface MissingMediaItem {
  id: number;
  path: string;
  filename: string;
  size: number;
  missing_since: string | null;
  missing_confirmed: boolean;
  parent_directory: string;
  thumbnail_path?: string | null;
}

export interface MissingSummaryEntry {
  folder: string;
  count: number;
}

export interface MissingMediaPage extends CursorPage<MissingMediaItem> {
  total: number;
  summary: MissingSummaryEntry[];
}

export interface MissingBulkActionPayload {
  media_ids?: number[];
  select_all?: boolean;
  exclude_ids?: number[];
  path_prefix?: string | null;
  include_confirmed?: boolean;
}

export interface MissingConfirmResponse {
  deleted: number;
}

export interface MissingResetResponse {
  cleared: number;
}

export interface BrokenMediaItem {
  id: number;
  path: string;
  filename: string;
  size: number;
  processing_error: string;
  parent_directory: string;
  thumbnail_path?: string | null;
  inserted_at: string;
}

export interface BrokenMediaPage extends CursorPage<BrokenMediaItem> {
  total: number;
}

export interface BrokenResolvePayload {
  media_ids?: number[];
  select_all?: boolean;
  action: "DELETE_FILES" | "DELETE_RECORDS" | "BLACKLIST_RECORDS";
}

export interface DuplicatePage {
  items: DuplicateGroup[];
  next_cursor: string | null;
}

/** A media row in the maintenance review lists. */
export interface ReviewMediaItem {
  id: number;
  filename: string;
  path: string;
  size: number;
  thumbnail_path: string | null;
  width: number | null;
  height: number | null;
  duration: number | null;
  inserted_at: string;
}

export interface BlurMediaItem extends ReviewMediaItem {
  laplacian_score: number;
}

export interface LowResMediaItem extends ReviewMediaItem {
  width: number;
  height: number;
  pixel_count: number;
}

export interface NoPersonsMediaItem extends ReviewMediaItem {
  faces_extracted: boolean;
}

export interface ShortVideoItem extends ReviewMediaItem {
  duration: number;
}

// Timeline
export interface TimelineEvent {
  id: number;
  title: string;
  description?: string;
  event_date: Date; // ISO date string e.g., "2025-06-30"
  recurrence?: "yearly";
  person_id: number;
}

export type TimelineEventCreate = Omit<TimelineEvent, "id" | "person_id">;
export type TimelineEventUpdate = Partial<TimelineEventCreate>;
export interface TimelineMediaItem {
  type: "media";
  date: string;
  items: MediaPreview;
}

export interface MediaItemGroup {
  type: "media_group";
  date: string;
  items: MediaPreview[];
}

// This represents an event, which is displayed individually
export interface EventDisplayItem {
  type: "event";
  date: string;
  event: TimelineEvent;
}

/** One row of `/api/person/{id}/timeline`: a single media item or an event. */
export type TimelineEntry = TimelineMediaItem | EventDisplayItem;
export type TimelineDisplayItem = MediaItemGroup | EventDisplayItem;

export interface VersionUpdateInfo {
  update_check_enabled: boolean;
  current_version: string;
  latest_version?: string | null;
  latest_tag?: string | null;
  update_available?: boolean;
  release_url?: string | null;
  published_at?: string | null;
  checked_at?: string | null;
  repo?: string | null;
  error?: string | null;
}

export interface MediaDirectory {
  path: string;
  read_only?: boolean;
}

export interface AppConfig {
  general: {
    port: number;
    presentation_mode: boolean;
    enable_people: boolean;
    meme_mode: boolean;
    write_location_to_files: boolean;
    write_xmp_sidecars: boolean;
    tinge_executable: string;
    is_docker: boolean;
    is_binary: boolean;
    domain: string;
    person_relationship_max_nodes: number;
    thumb_dir_folder_size: number;
    data_dir: string;
    database_dir: string;
    omoide_dir: string;
    thumb_dir: string;
    media_dirs: MediaDirectory[];
    static_dir: string;
    models_dir: string;
    database_url: string;
    update_check_repo: string | null;
    update_check_cache_minutes: number;
    update_check_timeout_seconds: number;
    home_widgets: { id: string; enabled: boolean }[];
  };
  scan: {
    auto_scan: boolean;
    scan_interval_minutes: number;
    auto_clean_on_scan: boolean;
    auto_cleanup_without_review: boolean;
    auto_cleanup_grace_hours: number;
    auto_cluster_on_scan: boolean;
    auto_rotate: boolean;
    skip_thumbnails_on_scan: boolean;
    VIDEO_SUFFIXES: string[];
    IMAGE_SUFFIXES: string[];
  };
  ai: {
    clip_model_enum: (string | number)[];
    clip_model: string;
    clip_model_embedding_size: number;
    clip_model_pretrained: string;
    min_search_dist: number;
    min_similarity_dist: number;
  };
  tagging: {
    auto_tagging: boolean;
    use_default_tags: boolean;
    custom_tags: string[];
    backend: "clip" | "hybrid";
    photo_views: "center" | "full" | "multi";
    similarity_threshold: number;
    target_precision: number;
    learn_from_feedback: boolean;
    tag_descriptions: Record<string, string[]>;
    calibrated_thresholds: Record<string, Record<string, number>>;
    ram_model_path: string | null;
  };
  face_recognition: {
    preset: "strict" | "normal" | "loose" | "custom";
    face_detection_model: "buffalo_l" | "buffalo_s";
    face_recognition_min_confidence: number;
    existing_person_cosine_threshold: number;
    existing_person_min_cosine_margin: number;
    rerun_face_iou_dedupe_threshold: number;
    face_recognition_min_face_pixels: number;
    face_sharpness_filter_enabled: boolean;
    face_sharpness_min_variance: number;
    person_min_face_count: number;
    person_min_media_count: number;
    person_merge_search_k: number;
    person_cluster_max_l2_radius: number;
    person_merge_percent_similarity: number;
    cluster_batch_size: number;
    cluster_seed_min_det_score: number;
    cluster_seed_min_frontality: number;
    person_matching_max_prototypes: number;
    hdbscan_min_cluster_size: number;
    hdbscan_min_samples: number;
    hdbscan_cluster_selection_method: string;
    hdbscan_cluster_selection_epsilon: number;
    hdbscan_min_membership_probability: number;
    cw_threshold: number;
    cw_k_neighbors: number;
    cw_iterations: number;
    cw_min_member_similarity: number;
  };
  duplicates: {
    duplicate_auto_handling: string;
    duplicate_auto_keep_rule: string;
  };
  events: {
    events_enabled: boolean;
    event_gap_hours: number;
    event_min_media: number;
    preserve_renamed_on_rebuild: boolean;
  };
  video: {
    auto_scene_detection: boolean;
    max_frames_per_video: number;
    convert_on_the_fly: boolean;
    auto_convert: VideoConversionMode;
  };
  processors: {
    exif_processor_active: boolean;
    face_processor_active: boolean;
    image_embedding_processor_active: boolean;
    blur_processor_active: boolean;
    media_batch_size: number;
  };
}

// Profiles
export interface ProfileEntry {
  name: string;
  path: string;
}

export interface ProfileListResponse {
  active_path: string;
  profiles: ProfileEntry[];
}

export interface ProfileHealth {
  active_path: string;
  active_exists: boolean;
  has_db: boolean;
  has_thumbs: boolean;
}

/**
 * EXIF record returned by `GET /api/media/{id}/processors/exif` (the endpoint
 * returns `null` when no EXIF row exists). Missing values may arrive as JSON
 * `null`; consumers only test them for truthiness, so they are typed optional.
 */
export interface ExifData {
  id?: number;
  media_id?: number;
  make?: string | null;
  model?: string | null;
  timestamp?: string | null;
  aperture?: string | null;
  exposure_time?: string | null;
  iso?: number | null;
  focal_length?: number | null;
  lat?: number | null;
  lon?: number | null;
  city?: string | null;
  country?: string | null;
}
