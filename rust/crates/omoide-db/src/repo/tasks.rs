//! `processingtask` rows (`app/models.py::ProcessingTask`).

use super::utc_now;
use sqlx::SqliteConnection;

/// `Status` values as stored.
pub mod status {
    pub const PENDING: &str = "pending";
    pub const RUNNING: &str = "running";
    pub const CANCELLED: &str = "cancelled";
    pub const COMPLETED: &str = "completed";
    pub const FAILED: &str = "failed";
}

#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct TaskRow {
    pub id: String,
    pub task_type: String,
    pub status: String,
    pub total: i64,
    pub processed: i64,
    pub created_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
}

/// A new pending task (`ProcessingTask(task_type=…, total=0, processed=0)`):
/// a uuid4 id, `created_at` = `datetime.now()` (local wall clock, the
/// model's default factory).
pub async fn create(c: &mut SqliteConnection, task_type: &str) -> sqlx::Result<String> {
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO processingtask (id, task_type, status, total, processed, created_at) \
         VALUES (?, ?, ?, 0, 0, ?)",
    )
    .bind(&id)
    .bind(task_type)
    .bind(status::PENDING)
    .bind(super::local_now())
    .execute(c)
    .await?;
    Ok(id)
}

pub async fn get(c: &mut SqliteConnection, id: &str) -> sqlx::Result<Option<TaskRow>> {
    sqlx::query_as(
        "SELECT id, task_type, status, total, processed, created_at, started_at, finished_at \
         FROM processingtask WHERE id = ?",
    )
    .bind(id)
    .fetch_optional(c)
    .await
}

pub async fn status(c: &mut SqliteConnection, id: &str) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar("SELECT status FROM processingtask WHERE id = ?")
        .bind(id)
        .fetch_optional(c)
        .await
}

/// The first running task of a type (`create_and_run_task` reuses it).
pub async fn running_of_type(
    c: &mut SqliteConnection,
    task_type: &str,
) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar("SELECT id FROM processingtask WHERE task_type = ? AND status = ? LIMIT 1")
        .bind(task_type)
        .bind(status::RUNNING)
        .fetch_optional(c)
        .await
}

/// `status = running`, `started_at = now (UTC)`; `processed` reset when
/// given.
pub async fn start(c: &mut SqliteConnection, id: &str, reset_processed: bool) -> sqlx::Result<()> {
    let sql = if reset_processed {
        "UPDATE processingtask SET status = ?, started_at = ?, processed = 0 WHERE id = ?"
    } else {
        "UPDATE processingtask SET status = ?, started_at = ? WHERE id = ?"
    };
    sqlx::query(sql)
        .bind(status::RUNNING)
        .bind(utc_now())
        .bind(id)
        .execute(c)
        .await?;
    Ok(())
}

pub async fn set_counts(
    c: &mut SqliteConnection,
    id: &str,
    total: i64,
    processed: i64,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE processingtask SET total = ?, processed = ? WHERE id = ?")
        .bind(total)
        .bind(processed)
        .bind(id)
        .execute(c)
        .await?;
    Ok(())
}

pub async fn set_total(c: &mut SqliteConnection, id: &str, total: i64) -> sqlx::Result<()> {
    sqlx::query("UPDATE processingtask SET total = ? WHERE id = ?")
        .bind(total)
        .bind(id)
        .execute(c)
        .await?;
    Ok(())
}

/// Final status and `finished_at = now (UTC)`.
pub async fn finish(c: &mut SqliteConnection, id: &str, status: &str) -> sqlx::Result<()> {
    sqlx::query("UPDATE processingtask SET status = ?, finished_at = ? WHERE id = ?")
        .bind(status)
        .bind(utc_now())
        .bind(id)
        .execute(c)
        .await?;
    Ok(())
}

/// `finish` only while the task is in one of `from` (`_run_task_guarded`
/// marks pending/running crashes failed, never a cancelled task).
pub async fn finish_if(
    c: &mut SqliteConnection,
    id: &str,
    from: &[&str],
    status: &str,
) -> sqlx::Result<bool> {
    let current = self::status(&mut *c, id).await?;
    if current.as_deref().is_some_and(|s| from.contains(&s)) {
        finish(c, id, status).await?;
        return Ok(true);
    }
    Ok(false)
}

/// Sets `status` (e.g. cancelled by the API) without touching the times.
pub async fn set_status(c: &mut SqliteConnection, id: &str, status: &str) -> sqlx::Result<()> {
    sqlx::query("UPDATE processingtask SET status = ? WHERE id = ?")
        .bind(status)
        .bind(id)
        .execute(c)
        .await?;
    Ok(())
}
