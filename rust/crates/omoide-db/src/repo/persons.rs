//! Person helpers shared by several tasks (`app/persons.py`).

use crate::vectors::{StoredVector, vector_from_stored};
use sqlx::SqliteConnection;

/// `auto_select_profile_face(person_id)`: the face whose embedding is
/// closest to the centroid of the person's unit embeddings; without usable
/// embeddings, the face with a thumbnail and the largest box (lowest id on
/// ties). Clears the profile face of a person without faces.
///
/// Fix F105: Python's fallback reads the stored `[x, y, w, h]` box as
/// `[x1, y1, x2, y2]`, so its "area" is `(w − x)·(h − y)`; the port uses
/// `w·h`.
pub async fn auto_select_profile_face(
    c: &mut SqliteConnection,
    person_id: i64,
) -> sqlx::Result<Option<i64>> {
    let Some(current): Option<Option<i64>> =
        sqlx::query_scalar("SELECT profile_face_id FROM person WHERE id = ?")
            .bind(person_id)
            .fetch_optional(&mut *c)
            .await?
    else {
        return Ok(None);
    };
    let faces: Vec<(i64, Option<String>, Option<String>)> =
        sqlx::query_as("SELECT id, thumbnail_path, bbox FROM face WHERE person_id = ? ORDER BY id")
            .bind(person_id)
            .fetch_all(&mut *c)
            .await?;
    if faces.is_empty() {
        if current.is_some() {
            set_profile_face(c, person_id, None).await?;
        }
        return Ok(None);
    }
    let mut ids = Vec::new();
    let mut vectors: Vec<Vec<f32>> = Vec::new();
    for (face_id, _, _) in &faces {
        let row: Option<(Option<Vec<u8>>, Option<String>)> = sqlx::query_as(
            "SELECT CASE WHEN typeof(embedding) = 'blob' THEN embedding END, \
             CASE WHEN typeof(embedding) = 'text' THEN embedding END \
             FROM face_embeddings WHERE face_id = ?",
        )
        .bind(face_id)
        .fetch_optional(&mut *c)
        .await?;
        let Some(vector) = row.and_then(|(blob, text)| match (blob, text) {
            (Some(b), _) => vector_from_stored(StoredVector::Blob(&b)),
            (_, Some(t)) => vector_from_stored(StoredVector::Text(&t)),
            _ => None,
        }) else {
            continue;
        };
        if vector.is_empty() {
            continue;
        }
        // np.linalg.norm of float32 accumulates in float32
        let norm = vector.iter().map(|x| x * x).sum::<f32>().sqrt();
        if !norm.is_finite() || norm == 0.0 {
            continue;
        }
        ids.push(*face_id);
        vectors.push(vector.iter().map(|x| x / norm).collect());
    }
    let mut best: Option<i64> = None;
    if !ids.is_empty() {
        let dim = vectors[0].len();
        if vectors.iter().all(|v| v.len() == dim) {
            let mut centroid = vec![0f32; dim];
            for v in &vectors {
                for (c, x) in centroid.iter_mut().zip(v) {
                    *c += x;
                }
            }
            let n = vectors.len() as f32;
            centroid.iter_mut().for_each(|c| *c /= n);
            let cn = centroid.iter().map(|x| x * x).sum::<f32>().sqrt();
            if cn > 0.0 {
                centroid.iter_mut().for_each(|c| *c /= cn);
            }
            let mut best_sim = f32::NEG_INFINITY;
            for (id, v) in ids.iter().zip(&vectors) {
                let sim: f32 = v.iter().zip(&centroid).map(|(a, b)| a * b).sum();
                // np.argmax: first maximum
                if sim > best_sim {
                    best_sim = sim;
                    best = Some(*id);
                }
            }
        }
    }
    let best = match best {
        Some(id) => id,
        None => {
            let score = |(id, thumb, bbox): &(i64, Option<String>, Option<String>)| {
                let has_thumb = i64::from(thumb.as_deref().is_some_and(|t| !t.is_empty()));
                let area = bbox
                    .as_deref()
                    .and_then(|b| serde_json::from_str::<Vec<f64>>(b).ok())
                    .filter(|b| b.len() >= 4)
                    .map(|b| (b[2] as i64).max(0) * (b[3] as i64).max(0))
                    .unwrap_or(0);
                (has_thumb, area, -id)
            };
            faces
                .iter()
                .max_by_key(|f| score(f))
                .map(|f| f.0)
                .unwrap_or(faces[0].0)
        }
    };
    if current != Some(best) {
        set_profile_face(c, person_id, Some(best)).await?;
    }
    Ok(Some(best))
}

async fn set_profile_face(
    c: &mut SqliteConnection,
    person_id: i64,
    face_id: Option<i64>,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE person SET profile_face_id = ? WHERE id = ?")
        .bind(face_id)
        .bind(person_id)
        .execute(c)
        .await?;
    Ok(())
}
