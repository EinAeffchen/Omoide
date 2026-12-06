//! The connection pool, configured like Python's SQLAlchemy engine
//! (`app/database.py::_make_engine` + `_set_sqlite_pragmas`):
//!
//! | Python | Rust |
//! |---|---|
//! | `sqlite:///<data>/database/omoide.db?mode=rwc` | `create_if_missing(true)` |
//! | `PRAGMA journal_mode=WAL` | `journal_mode(Wal)` |
//! | `PRAGMA synchronous=NORMAL` | `synchronous(Normal)` |
//! | `PRAGMA foreign_keys=ON` | `foreign_keys(true)` |
//! | `timeout=30` (busy timeout) | `busy_timeout(30 s)` |
//! | `pool_size=5, max_overflow=10` | `max_connections(15)` |
//!
//! Python's URL also asks for `cache=shared`; shared-cache mode is deprecated by
//! SQLite and changes locking to table-level `SQLITE_LOCKED` errors, so the Rust
//! port uses private caches with WAL (decision log, P1-4).

use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// SQLAlchemy's `pool_size + max_overflow`.
pub const MAX_CONNECTIONS: u32 = 15;

const BUSY_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error("cannot create the database directory {path}: {source}")]
    CreateDir {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("cannot open {path}: {source}")]
    Open {
        path: PathBuf,
        #[source]
        source: sqlx::Error,
    },
    #[error(transparent)]
    Sql(#[from] sqlx::Error),
}

/// Connection options for the database file at `path`.
pub fn connect_options(path: &Path) -> SqliteConnectOptions {
    SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Normal)
        .foreign_keys(true)
        .busy_timeout(BUSY_TIMEOUT)
}

/// Opens (creating if needed) the database at `path` with sqlite-vec available.
/// Does not run migrations or create the vec0 tables.
pub async fn connect(path: &Path) -> Result<SqlitePool, DbError> {
    crate::register_sqlite_vec();
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|source| DbError::CreateDir {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    SqlitePoolOptions::new()
        .max_connections(MAX_CONNECTIONS)
        .connect_with(connect_options(path))
        .await
        .map_err(|source| DbError::Open {
            path: path.to_path_buf(),
            source,
        })
}
