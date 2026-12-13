//! `app/api/tasks.py`: launching the background tasks, cancelling them,
//! and their status, progress and failures.

use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path as UrlPath, RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use omoide_config::VideoConversionMode;
use omoide_db::repo::tasks::{self as task_repo, TaskRow, status};
use omoide_db::repo::utc_now;
use omoide_db::{SqlitePool, repo::processor_runs};
use omoide_tasks::backfill::{run_backfill_face_quality, run_backfill_face_timestamps};
use omoide_tasks::blur_scores::compute_blur_scores;
use omoide_tasks::clip_build;
use omoide_tasks::conversion::run_convert_unplayable_videos;
use omoide_tasks::duplicates::run_duplicate_detection;
use omoide_tasks::maintenance::clean_missing_files;
use omoide_tasks::media_processing::{
    run_media_processing, run_processors_for_media, run_saved_processor,
};
use omoide_tasks::organize::{run_build_events, run_geocode_places};
use omoide_tasks::person_clustering::run_person_clustering;
use omoide_tasks::scan::run_scan;
use omoide_tasks::state::{get_failure_count, get_task_failures, get_task_progress};
use serde_json::{Map, Value, json};

use crate::body::Body;
use crate::error::{ApiError, ApiResult};
use crate::launch::{Job, TaskLaunch, create_and_run_task, skip_in_contract, spawn_job};
use crate::models::ProcessingTask;
use crate::params::{Checks, QueryMap};
use crate::state::AppState;

type Launch = ApiResult<Json<ProcessingTask>>;

async fn launch(
    state: &Arc<AppState>,
    headers: &HeaderMap,
    task_type: &'static str,
    job: Job,
) -> Launch {
    create_and_run_task(state, headers, TaskLaunch::new(task_type), job)
        .await
        .map(Json)
}

/// `POST /api/tasks/process_media`.
pub async fn start_media_processing(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Launch {
    tracing::info!("Starting processing!");
    let registry = state.registry.clone();
    let job: Job = Box::new(move |s, ctx, id| {
        run_media_processing(s, ctx, &registry, id);
        Ok(())
    });
    launch(&state, &headers, "process_media", job).await
}

/// `POST /api/tasks/cluster_persons`.
pub async fn start_person_clustering(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Launch {
    let job: Job = Box::new(run_person_clustering);
    launch(&state, &headers, "cluster_persons", job).await
}

/// `POST /api/tasks/scan`: the scan alone (the scheduler runs the chain).
pub async fn start_scan(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Launch {
    if state.settings().general.media_dirs.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "No media directories configured.",
        ));
    }
    let job: Job = Box::new(run_scan);
    launch(&state, &headers, "scan", job).await
}

/// `POST /api/tasks/find_duplicates?threshold=2`.
pub async fn start_duplicate_detection(
    State(state): State<Arc<AppState>>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Launch {
    let q = QueryMap::parse(query.as_deref());
    let mut checks = Checks::new();
    let threshold = checks.query_int(&q, "threshold").unwrap_or(2);
    checks.finish()?;
    let job: Job = Box::new(move |s, ctx, id| run_duplicate_detection(s, ctx, id, threshold));
    create_and_run_task(
        &state,
        &headers,
        TaskLaunch::new("find_duplicates").with_arguments(json!(threshold)),
        job,
    )
    .await
    .map(Json)
}

/// `POST /api/tasks/clean_missing_files`.
pub async fn start_missing_files_cleanup(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Launch {
    let job: Job = Box::new(|s, ctx, id| clean_missing_files(s, ctx, id).map(|_| ()));
    launch(&state, &headers, "clean_missing_files", job).await
}

/// `POST /api/tasks/compute_blur_scores`.
pub async fn start_blur_scoring(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Launch {
    let job: Job = Box::new(compute_blur_scores);
    launch(&state, &headers, "compute_blur_scores", job).await
}

/// `POST /api/tasks/build_events`.
pub async fn start_build_events(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Launch {
    let job: Job = Box::new(run_build_events);
    launch(&state, &headers, "build_events", job).await
}

/// `POST /api/tasks/geocode_places`.
pub async fn start_geocode_places(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Launch {
    let job: Job = Box::new(|s, _, id| run_geocode_places(s, id));
    launch(&state, &headers, "geocode_places", job).await
}

/// `POST /api/tasks/run_processor/{processor_name}?force=false`.
pub async fn start_single_processor(
    State(state): State<Arc<AppState>>,
    UrlPath(processor_name): UrlPath<String>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Launch {
    let q = QueryMap::parse(query.as_deref());
    let mut checks = Checks::new();
    let force = checks.query_bool(&q, "force").unwrap_or(false);
    checks.finish()?;
    if !omoide_tasks::registry::PROCESSOR_NAMES.contains(&processor_name.as_str()) {
        return Err(ApiError::not_found("Processor not found"));
    }
    crate::presentation::ensure_writable(&state)?;
    let pool = state.pool();
    let mut c = pool.acquire().await?;
    processor_runs::ensure(&mut c).await?;
    drop(c);
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let active: Option<String> = sqlx::query_scalar("SELECT id FROM processingtask WHERE task_type = 'run_processor' AND status IN ('pending', 'running', 'pausing') LIMIT 1")
        .fetch_optional(&mut *tx).await?;
    if let Some(id) = active {
        // Never silently reuse a run for a different processor or force mode.
        if let Some(run) = processor_runs::get(&mut tx, &id).await?
            && (run.processor_name != processor_name || run.force != force)
        {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "Another processor run is active. Pause or cancel it first.",
            ));
        }
        let row = task_repo::get(&mut tx, &id)
            .await?
            .ok_or_else(task_not_found)?;
        return Ok(Json(row.into()));
    }
    let paused: Option<String> = sqlx::query_scalar("SELECT r.task_id FROM processor_run r JOIN processingtask t ON t.id = r.task_id WHERE r.processor_name = ? AND t.status = 'paused' LIMIT 1")
        .bind(&processor_name).fetch_optional(&mut *tx).await?;
    if paused.is_some() {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "This processor has a paused run. Resume or cancel that run first.",
        ));
    }
    let id = task_repo::create(&mut tx, "run_processor").await?;
    processor_runs::create(&mut tx, &id, &processor_name, force).await?;
    let row = task_repo::get(&mut tx, &id)
        .await?
        .ok_or_else(task_not_found)?;
    tx.commit().await?;
    if !skip_in_contract(&state, &headers) {
        spawn_saved_processor(&state, pool, id);
    }
    Ok(Json(row.into()))
}

fn spawn_saved_processor(state: &Arc<AppState>, pool: SqlitePool, id: String) {
    let registry = state.registry.clone();
    spawn_job(
        state,
        pool,
        id,
        Box::new(move |s, ctx, id| run_saved_processor(s, ctx, &registry, id)),
    );
}

/// Pause at a file boundary. PAUSING acknowledges the request, PAUSED means
/// the worker has released its resources and the run is safe to resume.
pub async fn pause_task(
    State(state): State<Arc<AppState>>,
    UrlPath(id): UrlPath<String>,
) -> ApiResult<Json<Value>> {
    crate::presentation::ensure_writable(&state)?;
    let pool = state.pool();
    let mut c = pool.acquire().await?;
    processor_runs::ensure(&mut c).await?;
    drop(c);
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let row = task_repo::get(&mut tx, &id)
        .await?
        .ok_or_else(task_not_found)?;
    let clip = row.task_type == clip_build::TASK_TYPE;
    if !clip && processor_runs::get(&mut tx, &id).await?.is_none() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Only saved processor runs and CLIP builds can be paused.",
        ));
    }
    let changed = sqlx::query("UPDATE processingtask SET status = CASE WHEN status = 'pending' THEN 'paused' ELSE 'pausing' END WHERE id = ? AND status IN ('pending', 'running')")
        .bind(&id).execute(&mut *tx).await?.rows_affected();
    let current = task_repo::status(&mut tx, &id).await?.unwrap_or_default();
    if changed == 0 && current != status::PAUSING && current != status::PAUSED {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "This task cannot be paused.",
        ));
    }
    tx.commit().await?;
    Ok(Json(json!({"status": current})))
}

pub async fn resume_task(
    State(state): State<Arc<AppState>>,
    UrlPath(id): UrlPath<String>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    crate::presentation::ensure_writable(&state)?;
    let pool = state.pool();
    let mut c = pool.acquire().await?;
    processor_runs::ensure(&mut c).await?;
    drop(c);
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let row = task_repo::get(&mut tx, &id)
        .await?
        .ok_or_else(task_not_found)?;
    let clip = row.task_type == clip_build::TASK_TYPE;
    if (!clip && processor_runs::get(&mut tx, &id).await?.is_none()) || row.status != status::PAUSED
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Only a paused processor run or CLIP build can be resumed.",
        ));
    }
    if clip && omoide_db::clip_index::has_paused_consumers(&mut tx).await? {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Resume or cancel paused embedding or tagging jobs in Activity first.",
        ));
    }
    let active: i64 = sqlx::query_scalar("SELECT count(*) FROM processingtask WHERE task_type = ? AND status IN ('pending', 'running', 'pausing')")
        .bind(&row.task_type)
        .fetch_one(&mut *tx).await?;
    if active > 0 {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Another processor run is active. Pause or cancel it first.",
        ));
    }
    sqlx::query("UPDATE processingtask SET status = 'pending', finished_at = NULL WHERE id = ?")
        .bind(&id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    if !skip_in_contract(&state, &headers) {
        if clip {
            spawn_job(&state, pool, id, Box::new(clip_build::run));
        } else {
            spawn_saved_processor(&state, pool, id);
        }
    }
    Ok(Json(json!({"status": "pending"})))
}

/// `POST /api/tasks/run_processors_for_media` (`RunProcessorsForMediaRequest`).
pub async fn start_processors_for_media(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    bytes: Bytes,
) -> Launch {
    let mut checks = Checks::new();
    let body = Body::parse(&headers, &bytes, &mut checks)?;
    let media_ids = body.int_list(&mut checks, "media_ids");
    let processor_names = body.str_list(&mut checks, "processor_names");
    checks.finish()?;
    let (media_ids, processor_names) = (
        media_ids.unwrap_or_default(),
        processor_names.unwrap_or_default(),
    );
    let processor_names: Vec<String> = omoide_tasks::registry::PROCESSOR_NAMES
        .iter()
        .filter(|name| processor_names.iter().any(|requested| requested == **name))
        .map(|name| (*name).to_owned())
        .collect();
    if processor_names.is_empty() {
        return Err(ApiError::bad_request("No known processors were requested."));
    }
    let request = TaskLaunch::new("run_processor_for_media")
        .with_arguments(json!([media_ids, processor_names]));
    let registry = state.registry.clone();
    let job: Job = Box::new(move |s, ctx, id| {
        run_processors_for_media(s, ctx, &registry, id, &processor_names, &media_ids)
    });
    create_and_run_task(&state, &headers, request, job)
        .await
        .map(Json)
}

/// `POST /api/tasks/convert_videos`.
pub async fn start_convert_videos(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Launch {
    let mode = state.settings().video.auto_convert;
    if mode == VideoConversionMode::Off {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Choose a video conversion mode in the settings first.",
        ));
    }
    let job: Job =
        Box::new(move |s, ctx, id| run_convert_unplayable_videos(s, ctx, id, Some(mode)));
    create_and_run_task(
        &state,
        &headers,
        TaskLaunch::new("convert_videos").with_arguments(json!(mode)),
        job,
    )
    .await
    .map(Json)
}

/// `POST /api/tasks/backfill_face_timestamps`.
pub async fn start_backfill_face_timestamps(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Launch {
    let job: Job = Box::new(run_backfill_face_timestamps);
    launch(&state, &headers, "backfill_face_timestamps", job).await
}

/// `POST /api/tasks/backfill_face_quality`.
pub async fn start_backfill_face_quality(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Launch {
    let job: Job = Box::new(run_backfill_face_quality);
    launch(&state, &headers, "backfill_face_quality", job).await
}

fn task_not_found() -> ApiError {
    ApiError::not_found("Task not found")
}

const TASK_COLUMNS: &str = "processingtask.id, processingtask.task_type, processingtask.status, \
     processingtask.total, processingtask.processed, processingtask.created_at, \
     processingtask.started_at, processingtask.finished_at";

/// `POST /api/tasks/{task_id}/cancel`: pending/running or saved paused work becomes
/// `cancelled` (the job notices it at its next check). Return the persisted row.
pub async fn cancel_task(
    State(state): State<Arc<AppState>>,
    UrlPath(task_id): UrlPath<String>,
) -> ApiResult<Json<ProcessingTask>> {
    crate::presentation::ensure_writable(&state)?;
    let pool = state.pool();
    let mut c = pool.acquire().await?;
    processor_runs::ensure(&mut c).await?;
    drop(c);
    let mut c = pool.begin_with("BEGIN IMMEDIATE").await?;
    let Some(current) = task_repo::status(&mut c, &task_id).await? else {
        return Err(task_not_found());
    };
    if ![
        status::PENDING,
        status::RUNNING,
        status::PAUSING,
        status::PAUSED,
    ]
    .contains(&current.as_str())
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("Cannot cancel task in status {current}"),
        ));
    }
    sqlx::query("UPDATE processingtask SET status=?, finished_at=? WHERE processingtask.id = ?")
        .bind(status::CANCELLED)
        .bind(utc_now())
        .bind(&task_id)
        .execute(&mut *c)
        .await?;
    processor_runs::discard(&mut c, &task_id).await?;
    let row = task_repo::get(&mut c, &task_id)
        .await?
        .ok_or_else(task_not_found)?;
    c.commit().await?;
    Ok(Json(row.into()))
}

/// `ProcessingTaskRead`: the row, its in-memory progress and failure
/// count. Keys in Python's order: the row, the progress entry's keys, the
/// failure count, then the remaining fields' defaults.
fn task_read(row: TaskRow) -> Value {
    const EXTRA: [&str; 6] = [
        "current_item",
        "current_step",
        "failure_count",
        "merge_total",
        "merge_processed",
        "merge_pending",
    ];
    let failure_count = get_failure_count(&row.id);
    let progress = get_task_progress(&row.id);
    let mut out = match serde_json::to_value(ProcessingTask::from(row)) {
        Ok(Value::Object(m)) => m,
        _ => Map::new(),
    };
    if let Some(p) = progress {
        out.insert("current_item".into(), json!(p.current_item));
        out.insert("current_step".into(), json!(p.current_step));
        for (key, value) in p.extras {
            // unknown keys are dropped by the model
            if EXTRA.contains(&key.as_str()) && key != "failure_count" {
                out.insert(key, value);
            }
        }
    }
    out.insert("failure_count".into(), json!(failure_count));
    for key in EXTRA {
        out.entry(key).or_insert(Value::Null);
    }
    Value::Object(out)
}

async fn task_read_with_run(c: &mut sqlx::SqliteConnection, row: TaskRow) -> sqlx::Result<Value> {
    let run = processor_runs::get(c, &row.id).await?;
    let failures = if row.task_type == clip_build::TASK_TYPE {
        Some(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM clip_build_failure WHERE task_id=?")
                .bind(&row.id)
                .fetch_one(&mut *c)
                .await?,
        )
    } else {
        None
    };
    let mut value = task_read(row);
    if let Some(count) = failures.filter(|count| *count > 0) {
        value["failure_count"] = json!(count);
    }
    if let Some(run) = run {
        value["processor_name"] = json!(run.processor_name);
        value["force"] = json!(run.force);
    }
    Ok(value)
}

/// `GET /api/tasks/active`: pending/running and saved paused/pausing tasks.
pub async fn list_active_tasks(State(state): State<Arc<AppState>>) -> ApiResult<Json<Vec<Value>>> {
    let mut c = state.pool().acquire().await?;
    processor_runs::ensure(&mut c).await?;
    let rows: Vec<TaskRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {TASK_COLUMNS} FROM processingtask WHERE processingtask.status IN (?, ?, 'pausing', 'paused')"
    )))
    .bind(status::PENDING)
    .bind(status::RUNNING)
    .fetch_all(&mut *c)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push(task_read_with_run(&mut c, row).await?);
    }
    Ok(Json(out))
}

/// `GET /api/tasks/completed`: the latest completed task of each type.
pub async fn list_completed_tasks(
    State(state): State<Arc<AppState>>,
) -> ApiResult<Json<Vec<ProcessingTask>>> {
    let mut c = state.pool().acquire().await?;
    let rows: Vec<TaskRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {TASK_COLUMNS} FROM processingtask JOIN (SELECT processingtask.id AS id, \
         row_number() OVER (PARTITION BY processingtask.task_type ORDER BY \
         processingtask.finished_at DESC, processingtask.id DESC) AS rank FROM processingtask \
         WHERE processingtask.status = ?) AS anon_1 ON processingtask.id = anon_1.id \
         WHERE anon_1.rank = ?"
    )))
    .bind(status::COMPLETED)
    .bind(1)
    .fetch_all(&mut *c)
    .await?;
    Ok(Json(rows.into_iter().map(ProcessingTask::from).collect()))
}

/// `GET /api/tasks/{task_id}/failures`: the captured errors (in memory,
/// the last 500 of the 5 most recently failing tasks).
pub async fn get_task_failures_endpoint(
    State(state): State<Arc<AppState>>,
    UrlPath(task_id): UrlPath<String>,
) -> ApiResult<Json<Value>> {
    let mut c = state.pool().acquire().await?;
    let row = task_repo::get(&mut c, &task_id)
        .await?
        .ok_or_else(task_not_found)?;
    if row.task_type == clip_build::TASK_TYPE {
        let failures = omoide_db::clip_index::build_failures(&mut c, &task_id).await?;
        if !failures.is_empty() {
            return Ok(Json(json!(
                failures
                    .into_iter()
                    .map(|(path, reason)| json!({"path":path,"reason":reason}))
                    .collect::<Vec<_>>()
            )));
        }
    }
    let failures: Vec<Value> = get_task_failures(&task_id)
        .into_iter()
        .map(|f| json!({"path": f.path, "reason": f.reason}))
        .collect();
    Ok(Json(Value::Array(failures)))
}

/// `GET /api/tasks/{task_id}`.
pub async fn get_task(
    State(state): State<Arc<AppState>>,
    UrlPath(task_id): UrlPath<String>,
) -> ApiResult<Json<Value>> {
    let mut c = state.pool().acquire().await?;
    processor_runs::ensure(&mut c).await?;
    let row = task_repo::get(&mut c, &task_id)
        .await?
        .ok_or_else(task_not_found)?;
    Ok(Json(task_read_with_run(&mut c, row).await?))
}
