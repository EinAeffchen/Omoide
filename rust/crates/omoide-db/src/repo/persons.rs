//! Person helpers shared by several tasks (`app/persons.py`).

use std::collections::HashMap;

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

/// `float(np.linalg.norm(v))` of a 1-D float32 vector: BLAS `sdot`
/// (approximated by a float64 sum rounded once), square root in float32.
pub fn np_norm_1d(v: &[f32]) -> f32 {
    (v.iter().map(|x| f64::from(*x) * f64::from(*x)).sum::<f64>() as f32).sqrt()
}

/// The unit vector of a stored embedding blob, `None` for an undecodable,
/// empty or degenerate one (the checks of `_normalized_person_face_vectors`
/// and `_load_person_prototype_matrix`).
pub fn unit_vector(blob: &[u8]) -> Option<Vec<f32>> {
    let v = vector_from_stored(StoredVector::Blob(blob))?;
    if v.is_empty() {
        return None;
    }
    let norm = np_norm_1d(&v);
    if !norm.is_finite() || norm == 0.0 {
        return None;
    }
    Some(v.iter().map(|x| x / norm).collect())
}

/// `compute_person_centroid`: the normalized mean of the person's unit face
/// embeddings (`face_embeddings` scan order), `None` without usable ones.
pub async fn compute_person_centroid(
    c: &mut SqliteConnection,
    person_id: i64,
) -> sqlx::Result<Option<Vec<f32>>> {
    let rows: Vec<Vec<u8>> =
        sqlx::query_scalar("SELECT embedding FROM face_embeddings WHERE person_id = ?")
            .bind(person_id)
            .fetch_all(&mut *c)
            .await?;
    Ok(centroid_from_rows(&rows))
}

/// [`compute_person_centroid`] over already read `face_embeddings` rows.
fn centroid_from_rows(rows: &[Vec<u8>]) -> Option<Vec<f32>> {
    let vectors: Vec<Vec<f32>> = rows.iter().filter_map(|b| unit_vector(b)).collect();
    let first = vectors.first()?;
    let dim = first.len();
    // vstack(...).mean(axis=0): rows accumulate in order, float32.
    let mut centroid = vec![0f32; dim];
    for v in vectors.iter().filter(|v| v.len() == dim) {
        for (c, x) in centroid.iter_mut().zip(v) {
            *c += x;
        }
    }
    let n = vectors.len() as f32;
    centroid.iter_mut().for_each(|c| *c /= n);
    let norm = np_norm_1d(&centroid);
    if norm > 0.0 && norm.is_finite() {
        centroid.iter_mut().for_each(|c| *c /= norm);
    }
    Some(centroid)
}

/// `get_person_embedding`: the person's stored centroid blob, else the
/// centroid computed from their face embeddings; `None` without usable ones.
pub async fn get_person_embedding(
    c: &mut SqliteConnection,
    person_id: i64,
) -> sqlx::Result<Option<Vec<u8>>> {
    let stored: Option<Option<Vec<u8>>> =
        sqlx::query_scalar("SELECT embedding FROM person_embeddings WHERE person_id=?")
            .bind(person_id)
            .fetch_optional(&mut *c)
            .await?;
    if let Some(blob) = stored.flatten().filter(|b| !b.is_empty()) {
        return Ok(Some(blob));
    }
    match compute_person_centroid(c, person_id).await? {
        Some(centroid) => Ok(Some(crate::vectors::vector_to_blob(&centroid))),
        None => {
            tracing::debug!("No usable face embeddings for person {person_id}");
            Ok(None)
        }
    }
}

/// `delete_face_embeddings`: drops the faces' rows of the vec table.
pub async fn delete_face_embeddings(
    c: &mut SqliteConnection,
    face_ids: &[i64],
) -> sqlx::Result<()> {
    for face_id in face_ids {
        sqlx::query("DELETE FROM face_embeddings WHERE face_id=?")
            .bind(face_id)
            .execute(&mut *c)
            .await?;
    }
    Ok(())
}

/// `person_has_appearances`: a face or a manual media link points at the
/// person.
pub async fn person_has_appearances(
    c: &mut SqliteConnection,
    person_id: i64,
) -> sqlx::Result<bool> {
    let any: Option<i64> = sqlx::query_scalar(
        "SELECT 1 WHERE EXISTS (SELECT 1 FROM face WHERE person_id = ?1) \
         OR EXISTS (SELECT 1 FROM personmedialink WHERE person_id = ?1)",
    )
    .bind(person_id)
    .fetch_optional(c)
    .await?;
    Ok(any.is_some())
}

/// `set_face_embedding_person`: mirrors face assignments into the
/// `face_embeddings` vec table (`None` is stored as -1).
pub async fn set_face_embedding_person(
    c: &mut SqliteConnection,
    face_ids: &[i64],
    person_id: Option<i64>,
) -> sqlx::Result<()> {
    for face_id in face_ids {
        sqlx::query("UPDATE face_embeddings SET person_id = ? WHERE face_id = ?")
            .bind(person_id.unwrap_or(-1))
            .bind(face_id)
            .execute(&mut *c)
            .await?;
    }
    Ok(())
}

/// `rebuild_person_embedding`: recomputes the stored centroid; removes a
/// person left without faces or manual links and re-selects a profile face
/// that no longer belongs to the person. `false` when the person is gone.
pub async fn rebuild_person_embedding(
    c: &mut SqliteConnection,
    person_id: i64,
) -> sqlx::Result<bool> {
    rebuild_with_rows(c, person_id, None).await
}

/// [`rebuild_person_embedding`] for each of `person_ids` in order, reading
/// their face embeddings in one scan. `face_embeddings.person_id` is an
/// unindexed vec0 metadata column, so each single rebuild scans every face
/// embedding (about 0.1 s at 100,000 faces; F135, L5). The rows and their
/// order per person are the same as the single query's, and rebuilding one
/// person never changes another's rows, so the centroids are identical.
pub async fn rebuild_person_embeddings(
    c: &mut SqliteConnection,
    person_ids: &[i64],
) -> sqlx::Result<()> {
    if let [person_id] = person_ids {
        rebuild_person_embedding(c, *person_id).await?;
        return Ok(());
    }
    if person_ids.is_empty() {
        return Ok(());
    }
    let ids = serde_json::to_string(person_ids).expect("ids serialize");
    let stored: Vec<(i64, Vec<u8>)> = sqlx::query_as(
        "SELECT person_id, embedding FROM face_embeddings \
          WHERE person_id IN (SELECT value FROM json_each(?))",
    )
    .bind(ids)
    .fetch_all(&mut *c)
    .await?;
    let mut rows: HashMap<i64, Vec<Vec<u8>>> = HashMap::new();
    for (person_id, embedding) in stored {
        rows.entry(person_id).or_default().push(embedding);
    }
    for &person_id in person_ids {
        let own = rows.get(&person_id).map_or(&[][..], Vec::as_slice);
        rebuild_with_rows(c, person_id, Some(own)).await?;
    }
    Ok(())
}

/// [`rebuild_person_embedding`] with the person's `face_embeddings` rows
/// when already read.
async fn rebuild_with_rows(
    c: &mut SqliteConnection,
    person_id: i64,
    rows: Option<&[Vec<u8>]>,
) -> sqlx::Result<bool> {
    let Some(profile): Option<Option<i64>> =
        sqlx::query_scalar("SELECT profile_face_id FROM person WHERE id = ?")
            .bind(person_id)
            .fetch_optional(&mut *c)
            .await?
    else {
        return Ok(false);
    };
    if !person_has_appearances(c, person_id).await? {
        remove_person(c, person_id).await?;
        return Ok(false);
    }
    sqlx::query("DELETE FROM person_embeddings WHERE person_id = ?")
        .bind(person_id)
        .execute(&mut *c)
        .await?;
    let centroid = match rows {
        Some(rows) => centroid_from_rows(rows),
        None => compute_person_centroid(c, person_id).await?,
    };
    if let Some(centroid) = centroid {
        sqlx::query("INSERT INTO person_embeddings(person_id, embedding) VALUES (?, ?)")
            .bind(person_id)
            .bind(crate::vectors::vector_to_blob(&centroid))
            .execute(&mut *c)
            .await?;
    }
    let profile_owner: Option<Option<i64>> = match profile {
        Some(face_id) => {
            sqlx::query_scalar("SELECT person_id FROM face WHERE id = ?")
                .bind(face_id)
                .fetch_optional(&mut *c)
                .await?
        }
        None => None,
    };
    if profile_owner.flatten() != Some(person_id) {
        auto_select_profile_face(c, person_id).await?;
    }
    Ok(true)
}

/// `remove_person`: unassigns the person's faces and deletes the person
/// with its centroid, tag links, timeline events, relationships and manual
/// media links. `false` when there is no such person (Python raises 404).
/// Python's presentation-mode guard (`ensure_writable`) is the caller's.
pub async fn remove_person(c: &mut SqliteConnection, person_id: i64) -> sqlx::Result<bool> {
    let exists: Option<i64> = sqlx::query_scalar("SELECT id FROM person WHERE id = ?")
        .bind(person_id)
        .fetch_optional(&mut *c)
        .await?;
    if exists.is_none() {
        return Ok(false);
    }
    let faces: Vec<i64> = sqlx::query_scalar("SELECT id FROM face WHERE person_id = ? ORDER BY id")
        .bind(person_id)
        .fetch_all(&mut *c)
        .await?;
    sqlx::query("UPDATE face SET person_id = NULL WHERE person_id = ?")
        .bind(person_id)
        .execute(&mut *c)
        .await?;
    set_face_embedding_person(c, &faces, None).await?;
    for sql in [
        "DELETE FROM person_embeddings WHERE person_id = ?1",
        "DELETE FROM persontaglink WHERE person_id = ?1",
        "DELETE FROM timelineevent WHERE person_id = ?1",
        "DELETE FROM person_relationship WHERE person_a_id = ?1 OR person_b_id = ?1",
        "DELETE FROM personmedialink WHERE person_id = ?1",
        "DELETE FROM person WHERE id = ?1",
    ] {
        sqlx::query(sql).bind(person_id).execute(&mut *c).await?;
    }
    Ok(true)
}

/// `recalculate_person_appearance_counts`: distinct media over the persons'
/// faces and manual media links.
pub async fn recalculate_appearance_counts(
    c: &mut SqliteConnection,
    person_ids: &[i64],
) -> sqlx::Result<()> {
    if person_ids.is_empty() {
        return Ok(());
    }
    let ids = serde_json::to_string(person_ids).unwrap_or_default();
    let counts: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT person_id, COUNT(DISTINCT media_id) FROM ( \
           SELECT person_id, media_id FROM face \
            WHERE person_id IN (SELECT value FROM json_each(?1)) \
           UNION ALL \
           SELECT person_id, media_id FROM personmedialink \
            WHERE person_id IN (SELECT value FROM json_each(?1))) \
         GROUP BY person_id",
    )
    .bind(&ids)
    .fetch_all(&mut *c)
    .await?;
    let mut seen = std::collections::HashSet::new();
    for pid in person_ids {
        if !seen.insert(*pid) {
            continue;
        }
        let count = counts.iter().find(|(p, _)| p == pid).map_or(0, |(_, n)| *n);
        sqlx::query("UPDATE person SET appearance_count = ? WHERE id = ?")
            .bind(count)
            .bind(pid)
            .execute(&mut *c)
            .await?;
    }
    Ok(())
}

/// A `person_relationship` row.
#[derive(Debug, Clone, PartialEq)]
struct Relationship {
    a: i64,
    b: i64,
    count: i64,
    last_media_id: Option<i64>,
    updated_at: Option<String>,
}

fn later(a: Option<&str>, b: Option<&str>) -> bool {
    // relationship.updated_at > existing.updated_at, compared as datetimes
    match (
        a.and_then(super::parse_sa_datetime),
        b.and_then(super::parse_sa_datetime),
    ) {
        (Some(x), Some(y)) => x > y,
        _ => false,
    }
}

/// `merge_person_into(source, target)`: faces, timeline events, tags,
/// manual media links and relationships move to the target, which inherits
/// a missing profile face, a missing name and the favorite flag; then the
/// source is deleted and the target's count and centroid are rebuilt.
/// `false` (nothing changed) when the ids are equal or a person is missing
/// (Python raises 400/404). Does not commit.
pub async fn merge_person_into(
    c: &mut SqliteConnection,
    source_id: i64,
    target_id: i64,
) -> sqlx::Result<bool> {
    if source_id == target_id {
        return Ok(false);
    }
    type PersonCols = (Option<String>, bool, Option<i64>);
    let get = |id: i64| {
        sqlx::query_as::<_, PersonCols>(
            "SELECT name, is_favorite, profile_face_id FROM person WHERE id = ?",
        )
        .bind(id)
    };
    let Some(source) = get(source_id).fetch_optional(&mut *c).await? else {
        return Ok(false);
    };
    let Some(target) = get(target_id).fetch_optional(&mut *c).await? else {
        return Ok(false);
    };
    for sql in [
        "UPDATE face SET person_id = ?1 WHERE person_id = ?2",
        "UPDATE face_embeddings SET person_id = ?1 WHERE person_id = ?2",
        "UPDATE timelineevent SET person_id = ?1 WHERE person_id = ?2",
    ] {
        sqlx::query(sql)
            .bind(target_id)
            .bind(source_id)
            .execute(&mut *c)
            .await?;
    }
    sqlx::query(
        "INSERT INTO persontaglink (person_id, tag_id) \
         SELECT ?1, tag_id FROM persontaglink WHERE person_id = ?2 \
            AND tag_id NOT IN (SELECT tag_id FROM persontaglink WHERE person_id = ?1)",
    )
    .bind(target_id)
    .bind(source_id)
    .execute(&mut *c)
    .await?;
    sqlx::query("DELETE FROM persontaglink WHERE person_id = ?")
        .bind(source_id)
        .execute(&mut *c)
        .await?;

    let (source_name, source_fav, source_profile) = source;
    let (target_name, target_fav, mut target_profile) = target;
    if target_profile.is_none() && source_profile.is_some() {
        target_profile = source_profile;
    }
    let blank = |n: &Option<String>| n.as_deref().is_none_or(|n| n.trim().is_empty());
    let name = if blank(&target_name) && !blank(&source_name) {
        source_name
    } else {
        target_name
    };
    sqlx::query("UPDATE person SET name = ?, is_favorite = ?, profile_face_id = ? WHERE id = ?")
        .bind(name)
        .bind(target_fav || source_fav)
        .bind(target_profile)
        .bind(target_id)
        .execute(&mut *c)
        .await?;

    sqlx::query(
        "INSERT INTO personmedialink (person_id, media_id, created_at) \
         SELECT ?1, media_id, ?3 FROM personmedialink WHERE person_id = ?2 \
            AND media_id NOT IN (SELECT media_id FROM personmedialink WHERE person_id = ?1)",
    )
    .bind(target_id)
    .bind(source_id)
    .bind(super::utc_now())
    .execute(&mut *c)
    .await?;
    sqlx::query("DELETE FROM personmedialink WHERE person_id = ?")
        .bind(source_id)
        .execute(&mut *c)
        .await?;

    merge_relationships(c, source_id, target_id).await?;

    if target_profile.is_none() {
        auto_select_profile_face(c, target_id).await?;
    }
    sqlx::query("DELETE FROM person WHERE id = ?")
        .bind(source_id)
        .execute(&mut *c)
        .await?;
    sqlx::query("DELETE FROM person_embeddings WHERE person_id = ?")
        .bind(source_id)
        .execute(&mut *c)
        .await?;
    recalculate_appearance_counts(c, &[target_id]).await?;
    rebuild_person_embedding(c, target_id).await?;
    Ok(true)
}

/// The relationship part of `merge_person_into`: the source's edges move
/// to the target (summed into an existing edge, whose `last_media_id`
/// follows the newer `updated_at`); an edge between the two is dropped.
async fn merge_relationships(
    c: &mut SqliteConnection,
    source_id: i64,
    target_id: i64,
) -> sqlx::Result<()> {
    type Row = (i64, i64, i64, Option<i64>, Option<String>);
    let select = "SELECT person_a_id, person_b_id, coappearance_count, last_media_id, updated_at \
                  FROM person_relationship";
    let to_rel = |(a, b, count, last_media_id, updated_at): Row| Relationship {
        a,
        b,
        count,
        last_media_id,
        updated_at,
    };
    let moving: Vec<Relationship> = sqlx::query_as::<_, Row>(sqlx::AssertSqlSafe(format!(
        "{select} WHERE person_a_id = ?1 OR person_b_id = ?1"
    )))
    .bind(source_id)
    .fetch_all(&mut *c)
    .await?
    .into_iter()
    .map(to_rel)
    .collect();
    sqlx::query("DELETE FROM person_relationship WHERE person_a_id = ?1 OR person_b_id = ?1")
        .bind(source_id)
        .execute(&mut *c)
        .await?;
    // (edge, already stored) in first-touched order
    let mut merged: Vec<(Relationship, bool)> = Vec::new();
    for rel in moving {
        let other = if rel.a == source_id { rel.b } else { rel.a };
        if other == target_id {
            continue;
        }
        let (a, b) = if target_id <= other {
            (target_id, other)
        } else {
            (other, target_id)
        };
        let pos = match merged.iter().position(|(e, _)| e.a == a && e.b == b) {
            Some(p) => Some(p),
            None => {
                let stored = sqlx::query_as::<_, Row>(sqlx::AssertSqlSafe(format!(
                    "{select} WHERE person_a_id = ? AND person_b_id = ?"
                )))
                .bind(a)
                .bind(b)
                .fetch_optional(&mut *c)
                .await?;
                stored.map(|row| {
                    merged.push((to_rel(row), true));
                    merged.len() - 1
                })
            }
        };
        match pos {
            Some(p) => {
                let existing = &mut merged[p].0;
                existing.count += rel.count;
                if rel.updated_at.is_some()
                    && (existing.updated_at.is_none()
                        || later(rel.updated_at.as_deref(), existing.updated_at.as_deref()))
                {
                    existing.updated_at = rel.updated_at.clone();
                    existing.last_media_id = rel.last_media_id;
                } else if existing.last_media_id.is_none() && rel.last_media_id.is_some() {
                    existing.last_media_id = rel.last_media_id;
                }
            }
            None => merged.push((
                Relationship {
                    a,
                    b,
                    count: rel.count,
                    last_media_id: rel.last_media_id,
                    updated_at: Some(rel.updated_at.unwrap_or_else(super::utc_now)),
                },
                false,
            )),
        }
    }
    for (rel, stored) in merged {
        let sql = if stored {
            "UPDATE person_relationship SET coappearance_count = ?3, last_media_id = ?4, \
             updated_at = ?5 WHERE person_a_id = ?1 AND person_b_id = ?2"
        } else {
            "INSERT INTO person_relationship \
             (person_a_id, person_b_id, coappearance_count, last_media_id, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5)"
        };
        sqlx::query(sql)
            .bind(rel.a)
            .bind(rel.b)
            .bind(rel.count)
            .bind(rel.last_media_id)
            .bind(rel.updated_at)
            .execute(&mut *c)
            .await?;
    }
    Ok(())
}
