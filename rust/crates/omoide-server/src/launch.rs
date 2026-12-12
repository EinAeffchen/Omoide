//! `app/tasks/common.py::create_and_run_task` for the API: a
//! `processingtask` row now, the job on a blocking thread after it
//! (Starlette runs background tasks after the response; the row the
//! response shows is read before the job starts either way).

use std::panic::AssertUnwindSafe;
use std::sync::Arc;

use axum::http::{HeaderMap, StatusCode};
use omoide_db::repo::tasks;
use omoide_tasks::media_processing::TaskError;
use omoide_tasks::pipeline::mark_crashed;
use omoide_tasks::processor::Context;
use omoide_tasks::session::Session;

use crate::error::{ApiError, ApiResult};
use crate::models::ProcessingTask;
use crate::presentation::ensure_writable;
use crate::state::AppState;

/// The contract tool's request header (PLAN §10.3): `skip` records the
/// launch without running the task.
pub const CONTRACT_TASKS_HEADER: &str = "x-omoide-contract-tasks";

/// A task body: `fn(task_id)` in Python.
pub type Job = Box<dyn FnOnce(&mut Session, &Context, &str) -> Result<(), TaskError> + Send>;

pub(crate) fn skip_in_contract(state: &AppState, headers: &HeaderMap) -> bool {
    state.contract_mode()
        && headers
            .get(CONTRACT_TASKS_HEADER)
            .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"skip"))
}

/// `create_and_run_task(session, background_tasks, task_type, job)`: a
/// running task of the type is returned instead of starting another.
pub async fn create_and_run_task(
    state: &Arc<AppState>,
    headers: &HeaderMap,
    task_type: &'static str,
    job: Job,
) -> ApiResult<ProcessingTask> {
    ensure_writable(state)?;
    let mut c = state.pool().acquire().await?;
    let existing = match tasks::running_of_type(&mut c, task_type).await {
        Ok(existing) => existing,
        Err(e) => {
            tracing::warn!("Database error while checking tasks: {e}");
            return Err(ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "Database is busy; try again shortly.",
            ));
        }
    };
    if let Some(id) = existing {
        tracing::info!("{task_type} is already running. Reusing existing task.");
        let row = tasks::get(&mut c, &id)
            .await?
            .ok_or_else(|| ApiError::internal("running task vanished"))?;
        return Ok(row.into());
    }
    let id = tasks::create(&mut c, task_type).await?;
    let row = tasks::get(&mut c, &id)
        .await?
        .ok_or_else(|| ApiError::internal("new task vanished"))?;
    drop(c);
    if !skip_in_contract(state, headers) {
        spawn_job(state.clone(), id, job);
    }
    Ok(row.into())
}

/// `_run_task_guarded`: a crash (error or panic) marks the task failed.
pub fn spawn_job(state: Arc<AppState>, task_id: String, job: Job) {
    tokio::task::spawn_blocking(move || {
        let mut s = match state.session() {
            Ok(s) => s,
            Err(e) => {
                tracing::error!("Background task {task_id} could not open a session: {e}");
                return;
            }
        };
        let ctx = state.context();
        let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| job(&mut s, &ctx, &task_id)));
        let error = match outcome {
            Ok(Ok(())) => return,
            Ok(Err(e)) => e,
            Err(panic) => {
                let message = panic
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| panic.downcast_ref::<&str>().map(|s| (*s).to_string()))
                    .unwrap_or_else(|| "panic".into());
                TaskError::Failed(message)
            }
        };
        // A fresh session: the job's may be mid-transaction.
        match state.session() {
            Ok(mut fresh) => mark_crashed(&mut fresh, &task_id, &error),
            Err(e) => tracing::error!("Could not mark crashed task {task_id} as failed: {e}"),
        }
    });
}
