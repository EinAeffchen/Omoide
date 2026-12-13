//! `ensure_vec_tables` (`app/database.py`): the four vec0 tables, created at
//! runtime because the CLIP dimension depends on the configured model.
//!
//! The statements are byte-for-byte Python's (indentation included) so that
//! `sqlite_master.sql` is identical for databases created by either side.

use sqlx::SqlitePool;

/// ArcFace (w600k_r50) embedding size.
pub const FACE_EMBEDDING_DIM: usize = 512;

fn statements(clip_dim: usize) -> [String; 4] {
    [
        format!(
            "
            CREATE VIRTUAL TABLE IF NOT EXISTS media_embeddings
            USING vec0(
                media_id  integer primary key,
                embedding float[{clip_dim}]
            );
            "
        ),
        "
            CREATE VIRTUAL TABLE IF NOT EXISTS face_embeddings
            USING vec0(
                face_id   integer primary key,
                person_id integer,
                embedding float[512]
            );
            "
        .to_owned(),
        "
            CREATE VIRTUAL TABLE IF NOT EXISTS person_embeddings
            USING vec0(
                person_id integer,
                embedding float[512]
               );
            "
        .to_owned(),
        format!(
            "
            CREATE VIRTUAL TABLE IF NOT EXISTS scene_embeddings
            USING vec0(
                scene_id integer primary key,
                media_id integer,
                embedding float[{clip_dim}]
            );
            "
        ),
    ]
}

/// Creates the vec0 tables if missing (idempotent, one transaction).
/// `clip_dim` is `settings.ai.clip_model.embedding_size()`.
///
/// Existing tables are left alone even when their dimension differs, exactly
/// like Python's `CREATE ... IF NOT EXISTS`.
pub async fn ensure_vec_tables(pool: &SqlitePool, clip_dim: usize) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    create_vec_tables(&mut tx, clip_dim).await?;
    tx.commit().await
}

pub(crate) async fn create_vec_tables(
    c: &mut sqlx::SqliteConnection,
    clip_dim: usize,
) -> sqlx::Result<()> {
    for sql in statements(clip_dim) {
        // Only the integer dimension is interpolated.
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&mut *c)
            .await?;
    }
    Ok(())
}
