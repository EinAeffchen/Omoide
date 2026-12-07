//! `face` rows as the face processor writes them.

use super::{persons, placeholders};
use sqlx::SqliteConnection;

/// A detected face before insertion.
#[derive(Debug, Clone, PartialEq)]
pub struct NewFace {
    pub thumbnail_path: String,
    /// `[x, y, w, h]`.
    pub bbox: [i64; 4],
    pub timestamp: Option<f64>,
    pub det_score: Option<f64>,
    pub frontality: Option<f64>,
}

/// The stored `bbox` values of the media's faces (JSON text).
pub async fn bboxes_of_media(
    c: &mut SqliteConnection,
    media_id: i64,
) -> sqlx::Result<Vec<Option<String>>> {
    sqlx::query_scalar("SELECT bbox FROM face WHERE media_id = ? ORDER BY id")
        .bind(media_id)
        .fetch_all(c)
        .await
}

/// `json.dumps([x, y, w, h])`.
pub fn bbox_json(b: &[i64; 4]) -> String {
    format!("[{}, {}, {}, {}]", b[0], b[1], b[2], b[3])
}

pub async fn insert(c: &mut SqliteConnection, media_id: i64, f: &NewFace) -> sqlx::Result<i64> {
    let id = sqlx::query(
        "INSERT INTO face (media_id, person_id, thumbnail_path, bbox, embedding, timestamp, det_score, frontality) \
         VALUES (?, NULL, ?, ?, NULL, ?, ?, ?)",
    )
    .bind(media_id)
    .bind(&f.thumbnail_path)
    .bind(bbox_json(&f.bbox))
    .bind(f.timestamp)
    .bind(f.det_score)
    .bind(f.frontality)
    .execute(c)
    .await?
    .last_insert_rowid();
    Ok(id)
}

/// `FaceProcessor.reset_for_media`'s database part: deletes the media's
/// unassigned faces with their embeddings, re-selects the profile face of
/// persons that used one of them, and returns their thumbnail paths for the
/// caller to unlink.
pub async fn delete_unassigned_of_media(
    c: &mut SqliteConnection,
    media_id: i64,
) -> sqlx::Result<Vec<String>> {
    let faces: Vec<(i64, Option<String>)> = sqlx::query_as(
        "SELECT id, thumbnail_path FROM face WHERE media_id = ? AND person_id IS NULL ORDER BY id",
    )
    .bind(media_id)
    .fetch_all(&mut *c)
    .await?;
    if faces.is_empty() {
        return Ok(Vec::new());
    }
    let sql = format!(
        "SELECT id FROM person WHERE profile_face_id IN ({})",
        placeholders(faces.len())
    );
    let mut q = sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(sql));
    for (id, _) in &faces {
        q = q.bind(id);
    }
    let owners = q.fetch_all(&mut *c).await?;
    let mut thumbs = Vec::new();
    for (id, thumb) in faces {
        super::embeddings::delete_face_embedding(&mut *c, id).await?;
        // A profile face reference blocks the delete (foreign keys are on;
        // Python's flush fails there, F106). The owner's profile face is
        // re-selected below, so clear the reference first.
        sqlx::query("UPDATE person SET profile_face_id = NULL WHERE profile_face_id = ?")
            .bind(id)
            .execute(&mut *c)
            .await?;
        sqlx::query("DELETE FROM face WHERE id = ?")
            .bind(id)
            .execute(&mut *c)
            .await?;
        if let Some(t) = thumb.filter(|t| !t.is_empty()) {
            thumbs.push(t);
        }
    }
    for pid in owners {
        persons::auto_select_profile_face(&mut *c, pid).await?;
    }
    Ok(thumbs)
}
