//! Duplicate groups and perceptual-hash bookkeeping
//! (`app/tasks/hashes.py`, `app/processors/duplicates.py`,
//! `app/tasks/duplicates.py`).

use sqlx::SqliteConnection;

/// The media columns the duplicate rules read.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct DuplicateCandidate {
    pub id: i64,
    pub path: String,
    pub size: Option<i64>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub duration: Option<f64>,
    pub created_at: Option<String>,
    pub inserted_at: Option<String>,
}

const CANDIDATE_COLUMNS: &str = "id, path, size, width, height, duration, created_at, inserted_at";

/// Media without a perceptual hash.
pub async fn count_unhashed(c: &mut SqliteConnection) -> sqlx::Result<i64> {
    sqlx::query_scalar("SELECT COUNT(id) FROM media WHERE phash IS NULL")
        .fetch_one(c)
        .await
}

/// The next `limit` media without a hash (`id`, `path`), in table order.
pub async fn unhashed_batch(
    c: &mut SqliteConnection,
    limit: i64,
) -> sqlx::Result<Vec<(i64, String)>> {
    sqlx::query_as("SELECT id, path FROM media WHERE phash IS NULL LIMIT ?")
        .bind(limit)
        .fetch_all(c)
        .await
}

pub async fn set_phash(c: &mut SqliteConnection, media_id: i64, phash: &str) -> sqlx::Result<()> {
    sqlx::query("UPDATE media SET phash = ? WHERE id = ?")
        .bind(phash)
        .bind(media_id)
        .execute(c)
        .await?;
    Ok(())
}

/// `DuplicateIgnore` pairs (`media_id_a`, `media_id_b`).
pub async fn ignored_pairs(c: &mut SqliteConnection) -> sqlx::Result<Vec<(i64, i64)>> {
    sqlx::query_as("SELECT media_id_a, media_id_b FROM duplicateignore")
        .fetch_all(c)
        .await
}

/// Hashes shared by more than one original (not derived) media, in
/// `GROUP BY` order.
pub async fn repeated_hashes(c: &mut SqliteConnection) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar(
        "SELECT phash FROM media \
          WHERE phash IS NOT NULL AND derived_from_id IS NULL AND length(phash) > 0 \
          GROUP BY phash HAVING count(id) > 1",
    )
    .fetch_all(c)
    .await
}

/// The original media carrying `phash`.
pub async fn media_with_hash(
    c: &mut SqliteConnection,
    phash: &str,
) -> sqlx::Result<Vec<DuplicateCandidate>> {
    let sql = format!(
        "SELECT {CANDIDATE_COLUMNS} FROM media WHERE phash = ? AND derived_from_id IS NULL"
    );
    sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(phash)
        .fetch_all(c)
        .await
}

/// The media among `ids` that still exist.
pub async fn media_by_ids(
    c: &mut SqliteConnection,
    ids: &[i64],
) -> sqlx::Result<Vec<DuplicateCandidate>> {
    let sql = format!(
        "SELECT {CANDIDATE_COLUMNS} FROM media WHERE id IN (SELECT value FROM json_each(?))"
    );
    sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(serde_json::to_string(ids).unwrap_or_default())
        .fetch_all(c)
        .await
}

/// Videos with a hash (`id`, `phash`, `duration`), derived ones included.
pub async fn video_hashes(c: &mut SqliteConnection) -> sqlx::Result<Vec<(i64, String, f64)>> {
    sqlx::query_as(
        "SELECT id, phash, duration FROM media \
          WHERE duration IS NOT NULL AND phash IS NOT NULL AND length(phash) > 0",
    )
    .fetch_all(c)
    .await
}

/// `_create_or_update_group(media_ids)`: puts the media into one group,
/// the smallest group any of them is in already (whose other groups' members
/// move along) or a new one. `created_at` (UTC, F136) is the creation time of a new group.
pub async fn create_or_update_group(
    c: &mut SqliteConnection,
    media_ids: &[i64],
    created_at: &str,
) -> sqlx::Result<()> {
    if media_ids.is_empty() {
        return Ok(());
    }
    let ids = serde_json::to_string(media_ids).unwrap_or_default();
    let mut connected: Vec<i64> = sqlx::query_scalar(
        "SELECT DISTINCT group_id FROM duplicatemedia WHERE media_id IN (SELECT value FROM json_each(?))",
    )
    .bind(&ids)
    .fetch_all(&mut *c)
    .await?;
    connected.sort_unstable();
    let target = match connected.first() {
        Some(g) => *g,
        None => sqlx::query("INSERT INTO duplicategroup (created_at) VALUES (?)")
            .bind(created_at)
            .execute(&mut *c)
            .await?
            .last_insert_rowid(),
    };
    let mut unique = Vec::new();
    for id in media_ids {
        if !unique.contains(id) {
            unique.push(*id);
        }
    }
    sqlx::query("DELETE FROM duplicatemedia WHERE media_id IN (SELECT value FROM json_each(?))")
        .bind(&ids)
        .execute(&mut *c)
        .await?;
    for id in &unique {
        sqlx::query("INSERT INTO duplicatemedia (group_id, media_id) VALUES (?, ?)")
            .bind(target)
            .bind(id)
            .execute(&mut *c)
            .await?;
    }
    if connected.len() > 1 {
        let others = serde_json::to_string(&connected[1..]).unwrap_or_default();
        sqlx::query(
            "UPDATE duplicatemedia SET group_id = ? WHERE group_id IN (SELECT value FROM json_each(?))",
        )
        .bind(target)
        .bind(others)
        .execute(&mut *c)
        .await?;
    }
    Ok(())
}

/// Empties the groups whose videos, sorted by length, have a gap of more than
/// `limit` seconds. Their rows stay, so that no new group gets an id an open
/// page may still act on.
pub async fn empty_mixed_length_groups(c: &mut SqliteConnection, limit: f64) -> sqlx::Result<()> {
    sqlx::query(
        "DELETE FROM duplicatemedia WHERE group_id IN (SELECT group_id FROM (SELECT group_id, \
          duration - lag(duration) OVER (PARTITION BY group_id ORDER BY duration) AS gap \
          FROM duplicatemedia JOIN media ON media.id = duplicatemedia.media_id) WHERE gap > ?)",
    )
    .bind(limit)
    .execute(c)
    .await?;
    Ok(())
}

/// The final cleanup of `run_duplicate_detection`: groups with fewer than
/// two members lose their members and their row. Returns their count.
pub async fn remove_small_groups(c: &mut SqliteConnection) -> sqlx::Result<usize> {
    let groups: Vec<i64> = sqlx::query_scalar(
        "SELECT group_id FROM (SELECT group_id, COUNT(*) AS cnt FROM duplicatemedia GROUP BY group_id) \
          WHERE cnt < 2",
    )
    .fetch_all(&mut *c)
    .await?;
    if groups.is_empty() {
        return Ok(0);
    }
    let ids = serde_json::to_string(&groups).unwrap_or_default();
    sqlx::query("DELETE FROM duplicatemedia WHERE group_id IN (SELECT value FROM json_each(?))")
        .bind(&ids)
        .execute(&mut *c)
        .await?;
    sqlx::query("DELETE FROM duplicategroup WHERE id IN (SELECT value FROM json_each(?))")
        .bind(&ids)
        .execute(&mut *c)
        .await?;
    Ok(groups.len())
}

/// Adds `path` to the blacklist unless it is there.
pub async fn blacklist(c: &mut SqliteConnection, path: &str) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO blacklist (path) SELECT ?1 WHERE NOT EXISTS (SELECT 1 FROM blacklist WHERE path = ?1)")
        .bind(path)
        .execute(c)
        .await?;
    Ok(())
}
