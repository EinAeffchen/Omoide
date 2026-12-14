//! Registry, vector tables, and coverage for model-specific CLIP indexes.

use omoide_config::ClipModel;
use sqlx::{AssertSqlSafe, SqliteConnection, SqlitePool};

pub const PENDING_CONDITION: &str =
    "NOT EXISTS(SELECT 1 FROM clip_active_coverage WHERE media_id=media.id)";
const PREPROCESSING: &str = "omoide-rgb-center-crop-l2-v1";

/// Shown wherever an AI feature needs CLIP but the profile has no active index.
/// That happens to libraries embedded before the index registry existed.
pub const NO_ACTIVE_INDEX: &str = "Omoide now records which CLIP model created each library's \
    search vectors. This library's vectors were created before that, so the model must be \
    confirmed once. Open Configuration → AI, check the suggested model and confirm it, \
    or build a new index.";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Index {
    id: i64,
    pub model: ClipModel,
}

impl Index {
    pub fn legacy(model: ClipModel) -> Self {
        Self { id: 0, model }
    }

    pub fn id(self) -> i64 {
        self.id
    }

    pub fn media(self) -> String {
        if self.id == 0 {
            "media_embeddings".into()
        } else {
            format!("clip_media_{}", self.id)
        }
    }

    pub fn scenes(self) -> String {
        if self.id == 0 {
            "scene_embeddings".into()
        } else {
            format!("clip_scene_{}", self.id)
        }
    }
}

#[derive(Debug, sqlx::FromRow)]
pub struct LegacyInventory {
    pub media_count: i64,
    pub scene_count: i64,
    pub media_dimension: Option<i64>,
    pub scene_dimension: Option<i64>,
}

impl LegacyInventory {
    pub fn is_empty(&self) -> bool {
        self.media_count == 0 && self.scene_count == 0
    }

    pub fn matches(&self, model: ClipModel) -> bool {
        let dim = Some(model.embedding_size() as i64);
        (self.media_count == 0 || self.media_dimension == dim)
            && (self.scene_count == 0 || self.scene_dimension == dim)
    }

    /// Best guess for the model that wrote these pre-registry vectors. Before
    /// the registry, embeddings always used the configured `ai.clip_model`, so
    /// that model wins when its dimension fits. Otherwise a dimension shared
    /// by several models (512: RoBERTa-base and ViT-B-32) resolves to the
    /// default model, which most libraries never changed.
    pub fn suggest(&self, configured: ClipModel) -> Option<(ClipModel, Suggestion)> {
        if self.is_empty() {
            return None;
        }
        let candidates: Vec<_> = ClipModel::ALL
            .into_iter()
            .filter(|m| self.matches(*m))
            .collect();
        if candidates.contains(&configured) {
            Some((configured, Suggestion::Configured))
        } else if let [only] = candidates[..] {
            Some((only, Suggestion::OnlyDimension))
        } else if candidates.contains(&ClipModel::default()) {
            Some((ClipModel::default(), Suggestion::Default))
        } else {
            None
        }
    }
}

/// Why [`LegacyInventory::suggest`] picked its model.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Suggestion {
    /// The configured `ai.clip_model` has the vectors' dimension.
    Configured,
    /// Only one supported model has the vectors' dimension.
    OnlyDimension,
    /// Several models share the dimension; the default model is the likeliest.
    Default,
}

impl Suggestion {
    pub fn as_str(self) -> &'static str {
        match self {
            Suggestion::Configured => "configured",
            Suggestion::OnlyDimension => "only_dimension",
            Suggestion::Default => "default",
        }
    }
}

#[derive(Debug, sqlx::FromRow)]
pub struct Selection {
    pub active_id: Option<i64>,
    pub pending_id: Option<i64>,
    pub task_id: Option<String>,
    pub free_previous: bool,
    pub legacy_resolved: bool,
    pub generation: i64,
    pub scope_id: String,
    pub legacy_owner: Option<i64>,
    pub freed_pages: Option<i64>,
}

pub async fn selection(c: &mut SqliteConnection) -> sqlx::Result<Option<Selection>> {
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='clip_selection')",
    )
    .fetch_one(&mut *c)
    .await?;
    if !exists {
        return Ok(None);
    }
    sqlx::query_as("SELECT * FROM clip_selection WHERE singleton=1")
        .fetch_one(c)
        .await
        .map(Some)
}

pub async fn lookup(c: &mut SqliteConnection, id: i64) -> sqlx::Result<Index> {
    let (name, weights, export, revision, preprocessing, dimension): (
        String, String, String, String, String, i64,
    ) = sqlx::query_as(
        "SELECT model,pretrained,export,export_revision,preprocessing,dimension FROM clip_index WHERE id=?",
    ).bind(id).fetch_one(c).await?;
    let model = ClipModel::ALL.into_iter().find(|m| {
        m.model_name() == name
            && m.pretrained() == weights
            && m.hf_repo() == export
            && m.hf_revision() == revision
            && m.embedding_size() as i64 == dimension
            && preprocessing == PREPROCESSING
    });
    match model {
        Some(model) if id > 0 => Ok(Index { id, model }),
        _ => Err(sqlx::Error::Protocol(format!(
            "Unsupported CLIP index identity {id}"
        ))),
    }
}

pub async fn active(
    c: &mut SqliteConnection,
    configured: ClipModel,
) -> sqlx::Result<Option<(Index, String)>> {
    match selection(c).await? {
        None => Ok(Some((Index::legacy(configured), String::new()))),
        Some(s) => match s.active_id {
            Some(id) => Ok(Some((
                lookup(c, id).await?,
                format!("{}/{}", s.scope_id, s.generation),
            ))),
            None => Ok(None),
        },
    }
}

async fn dimension(c: &mut SqliteConnection, table: &str) -> sqlx::Result<Option<i64>> {
    let ddl: Option<String> =
        sqlx::query_scalar("SELECT sql FROM sqlite_schema WHERE name=? AND type='table'")
            .bind(table)
            .fetch_optional(c)
            .await?;
    Ok(ddl.and_then(|ddl| {
        let normalized: String = ddl
            .to_ascii_lowercase()
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        normalized
            .split_once("embeddingfloat[")
            .and_then(|(_, suffix)| suffix.split_once(']'))
            .and_then(|(value, _)| value.parse().ok())
    }))
}

pub async fn inventory(c: &mut SqliteConnection) -> sqlx::Result<LegacyInventory> {
    Ok(LegacyInventory {
        media_count: sqlx::query_scalar("SELECT count(*) FROM media_embeddings")
            .fetch_one(&mut *c)
            .await?,
        scene_count: sqlx::query_scalar("SELECT count(*) FROM scene_embeddings")
            .fetch_one(&mut *c)
            .await?,
        media_dimension: dimension(c, "media_embeddings").await?,
        scene_dimension: dimension(c, "scene_embeddings").await?,
    })
}

pub async fn ensure(c: &mut SqliteConnection, model: ClipModel) -> sqlx::Result<Index> {
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO clip_index(model,pretrained,export,export_revision,preprocessing,dimension)
         VALUES(?,?,?,?,?,?) ON CONFLICT(model,pretrained,export,export_revision,preprocessing,dimension)
         DO UPDATE SET model=excluded.model RETURNING id",
    ).bind(model.model_name()).bind(model.pretrained()).bind(model.hf_repo())
        .bind(model.hf_revision()).bind(PREPROCESSING).bind(model.embedding_size() as i64)
        .fetch_one(&mut *c).await?;
    let index = Index { id, model };
    let (media, scene, dim) = (index.media(), index.scenes(), model.embedding_size());
    sqlx::raw_sql(AssertSqlSafe(format!(
        "CREATE VIRTUAL TABLE IF NOT EXISTS {media} USING vec0(media_id INTEGER PRIMARY KEY, embedding FLOAT[{dim}]);
         CREATE VIRTUAL TABLE IF NOT EXISTS {scene} USING vec0(scene_id INTEGER PRIMARY KEY, media_id INTEGER, embedding FLOAT[{dim}]);"
    ))).execute(c).await?;
    Ok(index)
}

pub async fn initialize(pool: &SqlitePool, configured: ClipModel) -> sqlx::Result<()> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    sqlx::raw_sql(
        "CREATE TABLE IF NOT EXISTS clip_index (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            model TEXT NOT NULL, pretrained TEXT NOT NULL, export TEXT NOT NULL,
            export_revision TEXT NOT NULL, preprocessing TEXT NOT NULL, dimension INTEGER NOT NULL,
            UNIQUE(model,pretrained,export,export_revision,preprocessing,dimension)
         );
         CREATE TABLE IF NOT EXISTS clip_selection (
            singleton INTEGER PRIMARY KEY CHECK(singleton=1),
            active_id INTEGER REFERENCES clip_index(id), pending_id INTEGER REFERENCES clip_index(id),
            task_id TEXT, free_previous INTEGER NOT NULL DEFAULT 0,
            legacy_resolved INTEGER NOT NULL DEFAULT 0, generation INTEGER NOT NULL DEFAULT 0,
            scope_id TEXT NOT NULL, freed_pages INTEGER, legacy_owner INTEGER
         );
         CREATE TABLE IF NOT EXISTS clip_coverage (
            index_id INTEGER NOT NULL REFERENCES clip_index(id) ON DELETE CASCADE,
            media_id INTEGER NOT NULL REFERENCES media(id) ON DELETE CASCADE,
            PRIMARY KEY(index_id,media_id)
         ) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS clip_coverage_media ON clip_coverage(media_id);
         CREATE TABLE IF NOT EXISTS clip_build_failure (
            task_id TEXT NOT NULL REFERENCES processingtask(id) ON DELETE CASCADE,
            path TEXT NOT NULL, reason TEXT NOT NULL, PRIMARY KEY(task_id,path)
         ) WITHOUT ROWID;
         CREATE VIEW IF NOT EXISTS clip_active_coverage AS
            SELECT media_id FROM clip_coverage JOIN clip_selection ON index_id=active_id;",
    ).execute(&mut *tx).await?;
    let created =
        sqlx::query("INSERT OR IGNORE INTO clip_selection(singleton,scope_id) VALUES(1,?)")
            .bind(uuid::Uuid::new_v4().to_string())
            .execute(&mut *tx)
            .await?
            .rows_affected()
            != 0;
    if created && inventory(&mut tx).await?.is_empty() {
        let initial = ensure(&mut tx, configured).await?;
        sqlx::query("UPDATE clip_selection SET active_id=?,legacy_resolved=1,generation=1")
            .bind(initial.id)
            .execute(&mut *tx)
            .await?;
    }
    for index in registered(&mut tx).await? {
        let expected = Some(index.model.embedding_size() as i64);
        for table in [index.media(), index.scenes()] {
            let actual = dimension(&mut tx, &table).await?;
            if actual != expected {
                return Err(sqlx::Error::Protocol(format!(
                    "Invalid CLIP vector table {table} for {}. Expected dimension {}, found {actual:?}.",
                    index.model,
                    index.model.embedding_size(),
                )));
            }
        }
    }
    tx.commit().await
}

pub async fn registered(c: &mut SqliteConnection) -> sqlx::Result<Vec<Index>> {
    let ids: Vec<i64> = sqlx::query_scalar("SELECT id FROM clip_index ORDER BY id")
        .fetch_all(&mut *c)
        .await?;
    let mut indexes = Vec::with_capacity(ids.len());
    for id in ids {
        indexes.push(lookup(c, id).await?);
    }
    Ok(indexes)
}

pub async fn tagging_condition(c: &mut SqliteConnection) -> sqlx::Result<&'static str> {
    if selection(c).await?.is_some() {
        Ok("EXISTS(SELECT 1 FROM clip_active_coverage WHERE media_id=media.id)")
    } else {
        Ok("media.embeddings_created=1")
    }
}

pub async fn covered(c: &mut SqliteConnection, index: Index, media_id: i64) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM clip_coverage WHERE index_id=? AND media_id=?)")
        .bind(index.id)
        .bind(media_id)
        .fetch_one(c)
        .await
}

pub async fn record_coverage(
    c: &mut SqliteConnection,
    index: Index,
    media_id: i64,
) -> sqlx::Result<()> {
    sqlx::query("INSERT OR IGNORE INTO clip_coverage(index_id,media_id) VALUES(?,?)")
        .bind(index.id)
        .bind(media_id)
        .execute(c)
        .await?;
    Ok(())
}

/// Forget a media vector and either one changed scene or all of its scenes.
/// Call in the same write transaction as the corresponding metadata mutation.
pub async fn invalidate(
    c: &mut SqliteConnection,
    media_id: i64,
    scene_id: Option<i64>,
) -> sqlx::Result<()> {
    let mut indexes = Vec::new();
    if selection(c).await?.is_some() {
        indexes = registered(c).await?;
        sqlx::query("DELETE FROM clip_coverage WHERE media_id=?")
            .bind(media_id)
            .execute(&mut *c)
            .await?;
    }
    indexes.push(Index::legacy(ClipModel::default()));
    for index in indexes {
        sqlx::query(AssertSqlSafe(format!(
            "DELETE FROM {} WHERE media_id=?",
            index.media()
        )))
        .bind(media_id)
        .execute(&mut *c)
        .await?;
        let key = if scene_id.is_some() {
            "scene_id"
        } else {
            "media_id"
        };
        sqlx::query(AssertSqlSafe(format!(
            "DELETE FROM {} WHERE {key}=?",
            index.scenes()
        )))
        .bind(scene_id.unwrap_or(media_id))
        .execute(&mut *c)
        .await?;
    }
    Ok(())
}

pub async fn adopt(c: &mut SqliteConnection, model: ClipModel) -> sqlx::Result<Index> {
    let index = ensure(c, model).await?;
    let (media, scene) = (index.media(), index.scenes());
    sqlx::raw_sql(AssertSqlSafe(format!(
        "INSERT INTO {media}(media_id,embedding)
         SELECT e.media_id,e.embedding FROM media_embeddings e JOIN media m ON m.id=e.media_id
         WHERE e.media_id NOT IN (SELECT media_id FROM {media});
         INSERT INTO {scene}(scene_id,media_id,embedding)
         SELECT e.scene_id,e.media_id,e.embedding FROM scene_embeddings e
         JOIN scene s ON s.id=e.scene_id AND s.media_id=e.media_id
         WHERE e.scene_id NOT IN (SELECT scene_id FROM {scene});
         INSERT OR IGNORE INTO clip_coverage(index_id,media_id)
         SELECT {},m.media_id FROM {media} m WHERE NOT EXISTS (
            SELECT 1 FROM scene s WHERE s.media_id=m.media_id AND NOT EXISTS (
                SELECT 1 FROM {scene} v WHERE v.scene_id=s.id
            )
         );",
        index.id,
    )))
    .execute(c)
    .await?;
    Ok(index)
}

/// Whether new vectors for `index` must also go to the pre-registry tables.
/// True while `index` is active and was adopted from them: Omoide 0.7.x reads
/// only those tables and skips media flagged `embeddings_created`, so this
/// keeps a rollback's semantic search complete for media embedded afterwards.
pub async fn mirrors_legacy(c: &mut SqliteConnection, index: Index) -> sqlx::Result<bool> {
    Ok(selection(c).await?.is_some_and(|s| {
        index.id > 0 && s.legacy_owner == Some(index.id) && s.active_id == Some(index.id)
    }))
}

/// Recreate empty legacy tables for compatibility after reclaiming their rows.
pub async fn reclaim_legacy(c: &mut SqliteConnection, dimension: usize) -> sqlx::Result<i64> {
    let before: i64 = sqlx::query_scalar("PRAGMA freelist_count")
        .fetch_one(&mut *c)
        .await?;
    sqlx::raw_sql("DROP TABLE media_embeddings; DROP TABLE scene_embeddings;")
        .execute(&mut *c)
        .await?;
    crate::vec_tables::create_vec_tables(c, dimension).await?;
    sqlx::query("UPDATE clip_selection SET legacy_owner=NULL")
        .execute(&mut *c)
        .await?;
    let after: i64 = sqlx::query_scalar("PRAGMA freelist_count")
        .fetch_one(c)
        .await?;
    Ok((after - before).max(0))
}

pub async fn drop_index(c: &mut SqliteConnection, index: Index) -> sqlx::Result<i64> {
    if index.id == 0 {
        return Err(sqlx::Error::Protocol(
            "Cannot drop legacy CLIP tables".into(),
        ));
    }
    let before: i64 = sqlx::query_scalar("PRAGMA freelist_count")
        .fetch_one(&mut *c)
        .await?;
    let deleted = sqlx::query(
        "DELETE FROM clip_index WHERE id=? AND NOT EXISTS
         (SELECT 1 FROM clip_selection WHERE active_id=? OR pending_id=?)",
    )
    .bind(index.id)
    .bind(index.id)
    .bind(index.id)
    .execute(&mut *c)
    .await?
    .rows_affected();
    if deleted == 0 {
        return Err(sqlx::Error::Protocol(
            "Cannot drop a selected CLIP index".into(),
        ));
    }
    sqlx::raw_sql(AssertSqlSafe(format!(
        "DROP TABLE {}; DROP TABLE {};",
        index.media(),
        index.scenes()
    )))
    .execute(&mut *c)
    .await?;
    let after: i64 = sqlx::query_scalar("PRAGMA freelist_count")
        .fetch_one(c)
        .await?;
    Ok((after - before).max(0))
}

pub async fn build_counts(c: &mut SqliteConnection, index: Index) -> sqlx::Result<(i64, i64)> {
    sqlx::query_as(
        "SELECT count(*),count(v.media_id) FROM media m
         LEFT JOIN clip_coverage v ON v.media_id=m.id AND v.index_id=?
         WHERE m.missing_since IS NULL AND m.processing_error IS NULL",
    )
    .bind(index.id)
    .fetch_one(c)
    .await
}

pub async fn has_paused_consumers(c: &mut SqliteConnection) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM processor_run r JOIN processingtask t ON t.id=r.task_id
         WHERE t.status='paused' AND r.processor_name IN ('embedding_extractor','auto_tagger'))",
    )
    .fetch_one(c)
    .await
}

pub async fn build_batch(
    c: &mut SqliteConnection,
    index: Index,
    after: i64,
) -> sqlx::Result<Vec<super::repo::media::MediaRow>> {
    use super::repo::media::COLUMNS;
    sqlx::query_as(AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM media WHERE media.id > ?
         AND missing_since IS NULL AND processing_error IS NULL
         AND NOT EXISTS (SELECT 1 FROM clip_coverage WHERE index_id=? AND media_id=media.id)
         ORDER BY media.id LIMIT 32",
    )))
    .bind(after)
    .bind(index.id)
    .fetch_all(c)
    .await
}

pub async fn build_failure(
    c: &mut SqliteConnection,
    task: &str,
    path: &str,
    reason: &str,
) -> sqlx::Result<()> {
    sqlx::query("INSERT OR REPLACE INTO clip_build_failure(task_id,path,reason) VALUES(?,?,?)")
        .bind(task)
        .bind(path)
        .bind(reason)
        .execute(c)
        .await?;
    Ok(())
}

pub async fn clear_build_failure(
    c: &mut SqliteConnection,
    task: &str,
    path: &str,
) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM clip_build_failure WHERE task_id=? AND path=?")
        .bind(task)
        .bind(path)
        .execute(c)
        .await?;
    Ok(())
}

pub async fn build_failures(
    c: &mut SqliteConnection,
    task: &str,
) -> sqlx::Result<Vec<(String, String)>> {
    sqlx::query_as(
        "SELECT path,reason FROM clip_build_failure WHERE task_id=? ORDER BY path LIMIT 500",
    )
    .bind(task)
    .fetch_all(c)
    .await
}
