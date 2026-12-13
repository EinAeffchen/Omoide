//! The vec0 embedding tables: `media_embeddings`, `scene_embeddings`,
//! `face_embeddings` (raw little-endian f32 blobs, constraint C2).

use crate::clip_index::Index;
use crate::vectors::{StoredVector, vector_from_stored, vector_to_blob};
use sqlx::SqliteConnection;

/// Decodes a stored embedding value (blob or JSON text).
fn decode(blob: Option<Vec<u8>>, text: Option<String>) -> Option<Vec<f32>> {
    match (blob, text) {
        (Some(b), _) => vector_from_stored(StoredVector::Blob(&b)),
        (_, Some(t)) => vector_from_stored(StoredVector::Text(&t)),
        _ => None,
    }
}

const SPLIT: &str = "CASE WHEN typeof(embedding) = 'blob' THEN embedding END, \
                     CASE WHEN typeof(embedding) = 'text' THEN embedding END";

/// `SELECT embedding FROM scene_embeddings WHERE scene_id = ?`: `None` when
/// there is no row, `Some(None)` when the stored value can't be decoded.
pub async fn scene_embedding(
    c: &mut SqliteConnection,
    index: Index,
    scene_id: i64,
) -> sqlx::Result<Option<Option<Vec<f32>>>> {
    let row: Option<(Option<Vec<u8>>, Option<String>)> = sqlx::query_as(sqlx::AssertSqlSafe(
        format!("SELECT {SPLIT} FROM {} WHERE scene_id = ?", index.scenes()),
    ))
    .bind(scene_id)
    .fetch_optional(c)
    .await?;
    Ok(row.map(|(b, t)| decode(b, t)))
}

/// The media's scene embeddings ordered by scene id (`stored_vectors(video=True)`).
pub async fn scene_embeddings_of_media(
    c: &mut SqliteConnection,
    index: Index,
    media_id: i64,
) -> sqlx::Result<Vec<Option<Vec<f32>>>> {
    let rows: Vec<(Option<Vec<u8>>, Option<String>)> =
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {SPLIT} FROM {} WHERE media_id = ? ORDER BY scene_id",
            index.scenes()
        )))
        .bind(media_id)
        .fetch_all(c)
        .await?;
    Ok(rows.into_iter().map(|(b, t)| decode(b, t)).collect())
}

/// `INSERT OR REPLACE INTO scene_embeddings(scene_id, media_id, embedding)`.
/// vec0 rejects REPLACE for an existing key, so an existing row is deleted
/// first (Python's statement fails then; scenes are new rows in practice).
pub async fn put_scene_embedding(
    c: &mut SqliteConnection,
    index: Index,
    scene_id: i64,
    media_id: i64,
    v: &[f32],
) -> sqlx::Result<()> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DELETE FROM {} WHERE scene_id = ?",
        index.scenes()
    )))
    .bind(scene_id)
    .execute(&mut *c)
    .await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO {}(scene_id, media_id, embedding) VALUES (?, ?, ?)",
        index.scenes()
    )))
    .bind(scene_id)
    .bind(media_id)
    .bind(vector_to_blob(v))
    .execute(c)
    .await?;
    Ok(())
}

/// `SELECT embedding FROM media_embeddings WHERE media_id = ?`.
pub async fn media_embedding(
    c: &mut SqliteConnection,
    index: Index,
    media_id: i64,
) -> sqlx::Result<Option<Option<Vec<f32>>>> {
    let row: Option<(Option<Vec<u8>>, Option<String>)> = sqlx::query_as(sqlx::AssertSqlSafe(
        format!("SELECT {SPLIT} FROM {} WHERE media_id = ?", index.media()),
    ))
    .bind(media_id)
    .fetch_optional(c)
    .await?;
    Ok(row.map(|(b, t)| decode(b, t)))
}

/// Replaces the media's search embedding (delete + insert: vec0 rejects
/// `INSERT OR REPLACE` for an existing key).
pub async fn put_media_embedding(
    c: &mut SqliteConnection,
    index: Index,
    media_id: i64,
    v: &[f32],
) -> sqlx::Result<()> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DELETE FROM {} WHERE media_id = ?",
        index.media()
    )))
    .bind(media_id)
    .execute(&mut *c)
    .await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO {}(media_id, embedding) VALUES (?, ?)",
        index.media()
    )))
    .bind(media_id)
    .bind(vector_to_blob(v))
    .execute(c)
    .await?;
    Ok(())
}

/// A new face's embedding, unassigned (`person_id = -1`).
pub async fn put_face_embedding(
    c: &mut SqliteConnection,
    face_id: i64,
    v: &[f32],
) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM face_embeddings WHERE face_id = ?")
        .bind(face_id)
        .execute(&mut *c)
        .await?;
    sqlx::query("INSERT INTO face_embeddings(face_id, person_id, embedding) VALUES (?, -1, ?)")
        .bind(face_id)
        .bind(vector_to_blob(v))
        .execute(c)
        .await?;
    Ok(())
}

pub async fn delete_face_embedding(c: &mut SqliteConnection, face_id: i64) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM face_embeddings WHERE face_id = ?")
        .bind(face_id)
        .execute(c)
        .await?;
    Ok(())
}
