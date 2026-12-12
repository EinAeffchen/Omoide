//! Rust-only additive checkpoint tables. The historical Alembic head and
//! media flags stay intact; a saved run owns a fixed queue of media IDs.
use sqlx::SqliteConnection;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ProcessorRun {
    pub task_id: String,
    pub processor_name: String,
    pub force: bool,
    pub initialized: bool,
}

pub async fn ensure(c: &mut SqliteConnection) -> sqlx::Result<()> {
    sqlx::raw_sql(
        "CREATE TABLE IF NOT EXISTS processor_run (
            task_id TEXT PRIMARY KEY, processor_name TEXT NOT NULL,
            force INTEGER NOT NULL, initialized INTEGER NOT NULL DEFAULT 0
        );
        CREATE TABLE IF NOT EXISTS processor_run_item (
            task_id TEXT NOT NULL, media_id INTEGER NOT NULL,
            PRIMARY KEY (task_id, media_id)
        );",
    )
    .execute(c)
    .await?;
    Ok(())
}

pub async fn get(c: &mut SqliteConnection, id: &str) -> sqlx::Result<Option<ProcessorRun>> {
    sqlx::query_as(
        "SELECT task_id, processor_name, force, initialized FROM processor_run WHERE task_id = ?",
    )
    .bind(id)
    .fetch_optional(c)
    .await
}

pub async fn create(
    c: &mut SqliteConnection,
    id: &str,
    name: &str,
    force: bool,
) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO processor_run (task_id, processor_name, force) VALUES (?, ?, ?)")
        .bind(id)
        .bind(name)
        .bind(force)
        .execute(c)
        .await?;
    Ok(())
}

/// Caller holds a write transaction: snapshot the eligible IDs exactly once.
pub async fn initialize(
    c: &mut SqliteConnection,
    id: &str,
    pending: Option<&str>,
) -> sqlx::Result<()> {
    if get(&mut *c, id).await?.is_none_or(|run| run.initialized) {
        return Ok(());
    }
    // The optional condition comes from the compiled processor registry only.
    let filter = pending.map(|v| format!(" AND ({v})")).unwrap_or_default();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO processor_run_item (task_id, media_id) SELECT ?, media.id FROM media \
         WHERE media.missing_since IS NULL AND media.processing_error IS NULL{filter}"
    )))
    .bind(id)
    .execute(&mut *c)
    .await?;
    sqlx::query("UPDATE processor_run SET initialized = 1 WHERE task_id = ?")
        .bind(id)
        .execute(&mut *c)
        .await?;
    sqlx::query("UPDATE processingtask SET total = (SELECT count(*) FROM processor_run_item WHERE task_id = ?), processed = 0 WHERE id = ?")
        .bind(id).bind(id).execute(c).await?;
    Ok(())
}

pub async fn next(c: &mut SqliteConnection, id: &str) -> sqlx::Result<Vec<i64>> {
    sqlx::query_scalar(
        "SELECT media_id FROM processor_run_item WHERE task_id = ? ORDER BY media_id LIMIT 100",
    )
    .bind(id)
    .fetch_all(c)
    .await
}

/// Caller commits this with the final media state; deleted/missing IDs also
/// leave the queue so they cannot shift the pagination or stall a resume.
pub async fn complete_item(c: &mut SqliteConnection, id: &str, media_id: i64) -> sqlx::Result<()> {
    let deleted = sqlx::query("DELETE FROM processor_run_item WHERE task_id = ? AND media_id = ?")
        .bind(id)
        .bind(media_id)
        .execute(&mut *c)
        .await?
        .rows_affected();
    if deleted > 0 {
        sqlx::query("UPDATE processingtask SET processed = processed + 1 WHERE id = ?")
            .bind(id)
            .execute(c)
            .await?;
    }
    Ok(())
}

pub async fn discard(c: &mut SqliteConnection, id: &str) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM processor_run_item WHERE task_id = ?")
        .bind(id)
        .execute(c)
        .await?;
    Ok(())
}
