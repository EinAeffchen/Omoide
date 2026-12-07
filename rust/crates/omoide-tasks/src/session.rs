//! A blocking database session for task threads.
//!
//! Python's tasks are synchronous code on worker threads with a SQLAlchemy
//! session. The port does the same: a task runs on a blocking thread and
//! drives the async sqlx repositories through the runtime handle. The
//! session holds one pooled connection in autocommit mode; [`Session::tx`]
//! groups the writes of one unit (Python's `safe_commit` points) into a
//! transaction, so locks are held only while writing, never during
//! inference.

use omoide_db::repo::media::{self, MediaRow};
use sqlx::pool::PoolConnection;
use sqlx::{Sqlite, SqliteConnection, SqlitePool};
use std::future::Future;
use std::pin::Pin;
use tokio::runtime::Handle;

pub type DbFuture<'c, T> = Pin<Box<dyn Future<Output = sqlx::Result<T>> + Send + 'c>>;

pub struct Session {
    rt: Handle,
    pool: SqlitePool,
    /// Always `Some` until dropped (returning it to the pool needs the
    /// runtime context).
    conn: Option<PoolConnection<Sqlite>>,
}

impl Drop for Session {
    fn drop(&mut self) {
        let _guard = self.rt.enter();
        self.conn.take();
    }
}

impl Session {
    /// Opens a session; must not be called from an async context.
    pub fn open(rt: Handle, pool: SqlitePool) -> sqlx::Result<Session> {
        let conn = rt.block_on(pool.acquire())?;
        Ok(Session {
            rt,
            pool,
            conn: Some(conn),
        })
    }

    pub fn handle(&self) -> &Handle {
        &self.rt
    }

    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    /// Runs statements on the session's connection (each autocommits).
    pub fn run<T>(
        &mut self,
        f: impl for<'c> FnOnce(&'c mut SqliteConnection) -> DbFuture<'c, T>,
    ) -> sqlx::Result<T> {
        let conn: &mut SqliteConnection = self.conn.as_mut().expect("session connection");
        self.rt.block_on(f(conn))
    }

    /// Runs `f` in a write transaction (`BEGIN IMMEDIATE`), committed when it
    /// succeeds and rolled back when it fails.
    pub fn tx<T>(
        &mut self,
        f: impl for<'c> FnOnce(&'c mut SqliteConnection) -> DbFuture<'c, T>,
    ) -> sqlx::Result<T> {
        let conn: &mut SqliteConnection = self.conn.as_mut().expect("session connection");
        self.rt.block_on(async move {
            sqlx::query("BEGIN IMMEDIATE").execute(&mut *conn).await?;
            match f(&mut *conn).await {
                Ok(v) => {
                    sqlx::query("COMMIT").execute(&mut *conn).await?;
                    Ok(v)
                }
                Err(e) => {
                    if let Err(rollback) = sqlx::query("ROLLBACK").execute(&mut *conn).await {
                        tracing::error!("Rollback failed: {rollback}");
                    }
                    Err(e)
                }
            }
        })
    }

    /// Writes back the processing columns of `m` (Python's `session.add(media)`
    /// + commit).
    pub fn save_media(&mut self, m: &MediaRow) -> sqlx::Result<()> {
        let row = m.clone();
        self.run(move |c| Box::pin(async move { media::save_processing_state(c, &row).await }))
    }

    /// Runs `f` on a fresh pooled connection (Python's throw-away sessions,
    /// e.g. the cancellation check).
    pub fn fresh<T>(
        &self,
        f: impl for<'c> FnOnce(&'c mut SqliteConnection) -> DbFuture<'c, T>,
    ) -> sqlx::Result<T> {
        self.rt.block_on(async {
            let mut conn = self.pool.acquire().await?;
            f(&mut conn).await
        })
    }
}
