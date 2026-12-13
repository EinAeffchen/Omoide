//! `app/tasks/common.py::create_and_run_task` for the API: a
//! `processingtask` row now, the job on a blocking thread after it
//! (Starlette runs background tasks after the response; the row the
//! response shows is read before the job starts either way).

use std::panic::AssertUnwindSafe;
use std::sync::Arc;

use axum::http::{HeaderMap, StatusCode};
use omoide_db::SqlitePool;
use omoide_db::repo::tasks::{self, TaskRow};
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

pub(crate) struct TaskLaunch {
    task_type: &'static str,
    arguments: Option<String>,
}

impl TaskLaunch {
    pub fn new(task_type: &'static str) -> Self {
        Self {
            task_type,
            arguments: None,
        }
    }

    pub fn with_arguments(mut self, arguments: serde_json::Value) -> Self {
        self.arguments = Some(arguments.to_string());
        self
    }
}

pub(crate) fn skip_in_contract(state: &AppState, headers: &HeaderMap) -> bool {
    state.contract_mode()
        && headers
            .get(CONTRACT_TASKS_HEADER)
            .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"skip"))
}

/// Match and create tasks under the same SQLite write transaction.
pub(crate) async fn create_and_run_task(
    state: &Arc<AppState>,
    headers: &HeaderMap,
    request: TaskLaunch,
    job: Job,
) -> ApiResult<ProcessingTask> {
    ensure_writable(state)?;
    let pool = state.pool();
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let (row, created) = enqueue(&mut tx, request).await?;
    tx.commit().await?;
    if created && !skip_in_contract(state, headers) {
        spawn_job(state, pool, row.id.clone(), job);
    }
    Ok(row.into())
}

/// The caller holds a write transaction and dispatches only a newly created row.
pub(crate) async fn enqueue(
    connection: &mut sqlx::SqliteConnection,
    request: TaskLaunch,
) -> ApiResult<(TaskRow, bool)> {
    tasks::ensure_launch_arguments(connection).await?;
    let active = tasks::active_launches(connection, request.task_type).await?;
    let (id, created) =
        if let Some((id, _)) = active.iter().find(|(_, args)| *args == request.arguments) {
            (id.clone(), false)
        } else if active.is_empty() {
            let id = tasks::create(connection, request.task_type).await?;
            if let Some(arguments) = request.arguments {
                tasks::save_launch_arguments(connection, &id, &arguments).await?;
            }
            (id, true)
        } else {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "A task of this type is already queued or running with different parameters.",
            ));
        };
    let row = tasks::get(connection, &id)
        .await?
        .ok_or_else(|| ApiError::internal("task vanished during launch"))?;
    Ok((row, created))
}

/// `_run_task_guarded`: a crash (error or panic) marks the task failed.
pub(crate) fn spawn_job(state: &Arc<AppState>, pool: SqlitePool, task_id: String, job: Job) {
    let state = state.clone();
    let generation = state.profile_generation();
    tokio::task::spawn_blocking(move || {
        let _lease = state.profile_gate.blocking_read();
        if state.profile_generation() != generation {
            return;
        }
        let rt = state.rt.clone();
        let ctx = state.context();
        let mut s = match Session::open(rt.clone(), pool.clone()) {
            Ok(s) => s,
            Err(e) => {
                tracing::error!("Background task {task_id} could not open a session: {e}");
                return;
            }
        };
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
        drop(s);
        match Session::open(rt, pool) {
            Ok(mut fresh) => mark_crashed(&mut fresh, &task_id, &error),
            Err(e) => tracing::error!("Could not mark crashed task {task_id} as failed: {e}"),
        }
    });
}
