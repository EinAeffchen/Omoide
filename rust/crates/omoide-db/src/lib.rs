//! SQLite access for Omoide. PLAN.md §6, tasks P1-4 (pool, pragmas, sqlite-vec,
//! vec0 tables) and P1-5 (migrations).
//!
//! sqlite-vec is compiled into the binary and registered as an auto extension,
//! so every connection has `vec0` without loading a `.dll/.so/.dylib`.

pub mod clip_index;
mod migrations;
mod pool;
pub mod repo;
mod sqlite_vec;
mod vec_tables;
pub mod vectors;

pub use migrations::{
    ALEMBIC_HEAD, MigrationError, MigrationReport, REVISIONS, prepare_database, run_migrations,
    run_migrations_to,
};
pub use pool::{DbError, MAX_CONNECTIONS, connect, connect_options};
pub use sqlite_vec::register_sqlite_vec;
pub use vec_tables::{FACE_EMBEDDING_DIM, ensure_vec_tables};

pub use sqlx::SqlitePool;
