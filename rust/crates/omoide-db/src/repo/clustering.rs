//! Queries of person clustering and face matching
//! (`app/tasks/clustering_queries.py`, the SQL of `face_matching.py`,
//! `person_merging.py` and `relationships.py`).

use sqlx::SqliteConnection;

/// `quality_seed_filter`'s thresholds: only faces meeting both (or without
/// quality data) may seed new persons.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SeedFilter {
    pub min_det_score: f64,
    pub min_frontality: f64,
}

const QUALITY_SQL: &str = " AND (f.det_score IS NULL OR f.det_score >= ?) \
                            AND (f.frontality IS NULL OR f.frontality >= ?)";

/// `fetch_faces_and_embeddings`' query: unassigned faces with an embedding
/// after `last_id`, by id, at most `limit` (raw blobs; the caller skips
/// unusable vectors).
pub async fn unassigned_faces(
    c: &mut SqliteConnection,
    last_id: i64,
    limit: i64,
    seed: Option<SeedFilter>,
) -> sqlx::Result<Vec<(i64, Vec<u8>, Option<f64>, Option<f64>)>> {
    let filter = if seed.is_some() { QUALITY_SQL } else { "" };
    let sql = format!(
        "SELECT f.id, fe.embedding, f.det_score, f.frontality FROM face AS f \
           JOIN face_embeddings AS fe ON fe.face_id = f.id \
          WHERE f.person_id IS NULL AND f.id > ?{filter} \
          ORDER BY f.id LIMIT ?"
    );
    let mut q = sqlx::query_as(sqlx::AssertSqlSafe(sql)).bind(last_id);
    if let Some(s) = seed {
        q = q.bind(s.min_det_score).bind(s.min_frontality);
    }
    q.bind(limit).fetch_all(c).await
}

/// Person, media and embedding of each usable reference face.
pub async fn merge_evidence(
    c: &mut SqliteConnection,
    seed: SeedFilter,
) -> sqlx::Result<Vec<(i64, i64, Vec<u8>)>> {
    let sql = format!(
        "SELECT f.person_id, f.media_id, fe.embedding FROM face AS f \
         JOIN face_embeddings AS fe ON fe.face_id = f.id \
         WHERE f.person_id IS NOT NULL{QUALITY_SQL}"
    );
    sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(seed.min_det_score)
        .bind(seed.min_frontality)
        .fetch_all(c)
        .await
}

/// Reference boxes in the same photo or video frame. Only read these for
/// proposed merges with common media, using the face.media_id index.
pub async fn shared_frame_boxes(
    c: &mut SqliteConnection,
    a: i64,
    b: i64,
    media: &[i64],
    seed: SeedFilter,
) -> sqlx::Result<Vec<(Option<String>, Option<String>, Option<i64>)>> {
    let sql = format!(
        "WITH refs AS (
            SELECT f.person_id, f.media_id, f.timestamp, f.bbox FROM face f
            WHERE f.media_id IN (SELECT value FROM json_each(?)) {QUALITY_SQL}
         )
         SELECT a.bbox, b.bbox, max(m.width, m.height)
         FROM refs a JOIN refs b ON b.media_id = a.media_id AND b.timestamp IS a.timestamp
         JOIN media m ON m.id = a.media_id
         WHERE a.person_id = ? AND b.person_id = ?"
    );
    sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(serde_json::to_string(media).expect("media ids serialize"))
        .bind(seed.min_det_score)
        .bind(seed.min_frontality)
        .bind(a)
        .bind(b)
        .fetch_all(c)
        .await
}

/// `get_face_total`: unassigned faces with an embedding.
pub async fn count_unassigned(
    c: &mut SqliteConnection,
    seed: Option<SeedFilter>,
) -> sqlx::Result<i64> {
    let filter = if seed.is_some() { QUALITY_SQL } else { "" };
    let sql = format!(
        "SELECT COUNT(*) FROM face AS f JOIN face_embeddings AS fe ON fe.face_id = f.id \
          WHERE f.person_id IS NULL{filter}"
    );
    let mut q = sqlx::query_scalar(sqlx::AssertSqlSafe(sql));
    if let Some(s) = seed {
        q = q.bind(s.min_det_score).bind(s.min_frontality);
    }
    q.fetch_one(c).await
}

/// `_load_person_prototype_matrix`'s query: `(person_id, embedding,
/// is_quality)` of every assigned face, in SQLite's scan order.
pub async fn assigned_face_embeddings(
    c: &mut SqliteConnection,
    seed: SeedFilter,
) -> sqlx::Result<Vec<(i64, Vec<u8>, bool)>> {
    let sql = format!(
        "SELECT f.person_id, fe.embedding, \
                CASE WHEN 1=1 {QUALITY_SQL} THEN 1 ELSE 0 END AS is_quality \
           FROM face AS f JOIN face_embeddings AS fe ON fe.face_id = f.id \
          WHERE f.person_id IS NOT NULL"
    );
    sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(seed.min_det_score)
        .bind(seed.min_frontality)
        .fetch_all(c)
        .await
}

/// Distinct media of the faces (`count(distinct(Face.media_id))`).
pub async fn distinct_media_count(c: &mut SqliteConnection, face_ids: &[i64]) -> sqlx::Result<i64> {
    sqlx::query_scalar(
        "SELECT COUNT(DISTINCT media_id) FROM face WHERE id IN (SELECT value FROM json_each(?))",
    )
    .bind(serde_json::to_string(face_ids).unwrap_or_default())
    .fetch_one(c)
    .await
}

/// A new unnamed person (`Person(name=None, profile_face_id,
/// appearance_count)`).
pub async fn create_person(
    c: &mut SqliteConnection,
    profile_face_id: i64,
    appearance_count: i64,
) -> sqlx::Result<i64> {
    let r = sqlx::query(
        "INSERT INTO person (name, age, gender, views, is_favorite, profile_face_id, appearance_count) \
         VALUES (NULL, NULL, NULL, 0, 0, ?, ?)",
    )
    .bind(profile_face_id)
    .bind(appearance_count)
    .execute(c)
    .await?;
    Ok(r.last_insert_rowid())
}

/// Sets `face.person_id` of the faces (ORM updates of
/// `_assign_faces_to_clusters`; the vec table is mirrored separately).
pub async fn set_face_person(
    c: &mut SqliteConnection,
    face_ids: &[i64],
    person_id: i64,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE face SET person_id = ? WHERE id IN (SELECT value FROM json_each(?))")
        .bind(person_id)
        .bind(serde_json::to_string(face_ids).unwrap_or_default())
        .execute(c)
        .await?;
    Ok(())
}

fn placeholders(n: usize) -> String {
    vec!["?"; n].join(", ")
}

/// `_bulk_assign_faces_to_persons`: per person (first-seen order), chunks
/// of 500 faces update `face` and `face_embeddings`.
pub async fn bulk_assign(
    c: &mut SqliteConnection,
    by_person: &[(i64, Vec<i64>)],
) -> sqlx::Result<()> {
    for (person_id, faces) in by_person {
        for chunk in faces.chunks(500) {
            for table in [
                "face SET person_id = ? WHERE id",
                "face_embeddings SET person_id = ? WHERE face_id",
            ] {
                let sql = format!("UPDATE {table} IN ({})", placeholders(chunk.len()));
                let mut q = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(person_id);
                for f in chunk {
                    q = q.bind(f);
                }
                q.execute(&mut *c).await?;
            }
        }
    }
    Ok(())
}

/// `_pool_video_tracks`' query: `(face id, media id, timestamp)` of the
/// video faces among `face_ids`, in chunks of 500.
pub async fn video_frames(
    c: &mut SqliteConnection,
    face_ids: &[i64],
) -> sqlx::Result<Vec<(i64, i64, f64)>> {
    let mut out = Vec::new();
    for chunk in face_ids.chunks(500) {
        let sql = format!(
            "SELECT id, media_id, timestamp FROM face WHERE timestamp IS NOT NULL AND id IN ({})",
            placeholders(chunk.len())
        );
        let mut q = sqlx::query_as::<_, (i64, i64, f64)>(sqlx::AssertSqlSafe(sql));
        for f in chunk {
            q = q.bind(f);
        }
        out.extend(q.fetch_all(&mut *c).await?);
    }
    Ok(out)
}

/// Whether the person has a stored centroid.
pub async fn has_person_embedding(c: &mut SqliteConnection, person_id: i64) -> sqlx::Result<bool> {
    let rows: Vec<i64> =
        sqlx::query_scalar("SELECT person_id FROM person_embeddings WHERE person_id = ?")
            .bind(person_id)
            .fetch_all(c)
            .await?;
    Ok(!rows.is_empty())
}

/// `merge_similar_persons`' k-NN query: the `k` nearest other centroids
/// (`person_id`, L2 distance), nearest first.
pub async fn nearest_persons(
    c: &mut SqliteConnection,
    person_id: i64,
    k: i64,
) -> sqlx::Result<Vec<(Option<i64>, f64)>> {
    sqlx::query_as(
        "SELECT person_id, distance FROM person_embeddings \
          WHERE embedding MATCH vec_f32((SELECT embedding FROM person_embeddings WHERE person_id = ?1)) \
            AND person_id != ?1 AND k = ?2 \
          ORDER BY distance",
    )
    .bind(person_id)
    .bind(k)
    .fetch_all(c)
    .await
}

/// Every stored person centroid: `person_id` and the raw little-endian
/// `f32` blob, in table order.
pub async fn person_centroids(
    c: &mut SqliteConnection,
) -> sqlx::Result<Vec<(Option<i64>, Vec<u8>)>> {
    sqlx::query_as("SELECT person_id, embedding FROM person_embeddings")
        .fetch_all(c)
        .await
}

/// One person's stored centroid rows (normally one).
pub async fn person_centroid_rows(
    c: &mut SqliteConnection,
    person_id: i64,
) -> sqlx::Result<Vec<Vec<u8>>> {
    sqlx::query_scalar("SELECT embedding FROM person_embeddings WHERE person_id = ?")
        .bind(person_id)
        .fetch_all(c)
        .await
}

/// Whether a person row exists.
pub async fn person_exists(c: &mut SqliteConnection, person_id: i64) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM person WHERE id = ?)")
        .bind(person_id)
        .fetch_one(c)
        .await
}

/// Keep user-curated identities stable. Read the flags inside the merge
/// transaction in case someone just named or edited one of these people.
pub async fn merge_priority(
    c: &mut SqliteConnection,
    a: i64,
    b: i64,
) -> sqlx::Result<Vec<(i64, bool, i64)>> {
    sqlx::query_as(
        "SELECT p.id,
                trim(coalesce(p.name, '')) != '' OR p.is_favorite
                OR EXISTS(SELECT 1 FROM persontaglink WHERE person_id = p.id)
                OR EXISTS(SELECT 1 FROM personmedialink WHERE person_id = p.id)
                OR EXISTS(SELECT 1 FROM timelineevent WHERE person_id = p.id) AS curated,
                coalesce(p.appearance_count, 0)
         FROM person p WHERE p.id IN (?1, ?2)
         ORDER BY p.id = ?1 DESC",
    )
    .bind(a)
    .bind(b)
    .fetch_all(c)
    .await
}

/// `rebuild_person_relationships`: replaces `person_relationship` with the
/// co-appearance counts over faces and manual media links. A pair's
/// `last_media_id` is the last shared media in first-seen media order;
/// rows are inserted in first-seen pair order. Returns the edge count.
pub async fn rebuild_relationships(
    c: &mut SqliteConnection,
    updated_at: &str,
) -> sqlx::Result<usize> {
    let rows: Vec<(Option<i64>, Option<i64>)> = sqlx::query_as(
        "SELECT media_id, person_id FROM face WHERE person_id IS NOT NULL \
         UNION ALL SELECT media_id, person_id FROM personmedialink",
    )
    .fetch_all(&mut *c)
    .await?;
    sqlx::query("DELETE FROM person_relationship")
        .execute(&mut *c)
        .await?;
    if rows.is_empty() {
        return Ok(0);
    }
    let mut media: indexmap::IndexMap<i64, std::collections::BTreeSet<i64>> =
        indexmap::IndexMap::new();
    for (media_id, person_id) in rows {
        if let (Some(m), Some(p)) = (media_id, person_id) {
            media.entry(m).or_default().insert(p);
        }
    }
    // pair -> (count, last media), first-seen order
    let mut pairs: indexmap::IndexMap<(i64, i64), (i64, i64)> = indexmap::IndexMap::new();
    for (media_id, persons) in &media {
        if persons.len() < 2 {
            continue;
        }
        let sorted: Vec<i64> = persons.iter().copied().collect();
        for (i, a) in sorted.iter().enumerate() {
            for b in &sorted[i + 1..] {
                let e = pairs.entry((*a, *b)).or_insert((0, *media_id));
                e.0 += 1;
                e.1 = *media_id;
            }
        }
    }
    for ((a, b), (count, last)) in &pairs {
        sqlx::query(
            "INSERT INTO person_relationship \
             (person_a_id, person_b_id, coappearance_count, last_media_id, updated_at) \
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(a)
        .bind(b)
        .bind(count)
        .bind(last)
        .bind(updated_at)
        .execute(&mut *c)
        .await?;
    }
    Ok(pairs.len())
}
