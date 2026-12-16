//! Tags, auto-tag links, tag feedback and the `TaggingFeature` cache
//! (`app/tagging_service.py`, `app/tagging_features.py`).

use std::collections::{HashMap, HashSet};

use sqlx::{Row, SqliteConnection};

/// A `MediaTagLink` joined with its tag's name.
#[derive(Debug, Clone, PartialEq)]
pub struct TagLink {
    pub tag_id: i64,
    pub name: String,
    pub auto_score: Option<f64>,
    pub auto_source: Option<String>,
}

/// Called in the unlink transaction, only when a link was actually removed.
pub async fn remove_unused_tag(c: &mut SqliteConnection, tag_id: i64) -> sqlx::Result<()> {
    let unused: bool = sqlx::query_scalar(
        "SELECT NOT EXISTS (SELECT 1 FROM mediataglink WHERE tag_id = ?1)
            AND NOT EXISTS (SELECT 1 FROM persontaglink WHERE tag_id = ?1)",
    )
    .bind(tag_id)
    .fetch_one(&mut *c)
    .await?;
    if !unused {
        return Ok(());
    }

    // Feedback has a foreign key to the tag. Keep rejections by name while
    // the tag is absent so auto-tagging cannot immediately recreate it.
    // Restore them on creation by any writer (manual, XMP, or auto-tagging).
    sqlx::raw_sql(
        "CREATE TABLE IF NOT EXISTS detached_tag_rejection (
            media_id INTEGER NOT NULL REFERENCES media(id) ON DELETE CASCADE,
            name TEXT NOT NULL, updated_at DATETIME NOT NULL,
            PRIMARY KEY (name, media_id)
        );
        CREATE INDEX IF NOT EXISTS ix_detached_tag_rejection_media
            ON detached_tag_rejection (media_id);
        CREATE TRIGGER IF NOT EXISTS restore_tag_rejections AFTER INSERT ON tag
        BEGIN
            INSERT INTO mediatagfeedback (media_id, tag_id, accepted, updated_at)
                SELECT media_id, NEW.id, 0, updated_at FROM detached_tag_rejection
                WHERE name = NEW.name;
            DELETE FROM detached_tag_rejection WHERE name = NEW.name;
        END;",
    )
    .execute(&mut *c)
    .await?;
    sqlx::query(
        "INSERT INTO detached_tag_rejection (media_id, name, updated_at)
         SELECT f.media_id, tag.name, f.updated_at FROM mediatagfeedback f
         JOIN tag ON tag.id = f.tag_id WHERE f.tag_id = ? AND f.accepted = 0",
    )
    .bind(tag_id)
    .execute(&mut *c)
    .await?;
    sqlx::query("DELETE FROM mediatagfeedback WHERE tag_id = ?")
        .bind(tag_id)
        .execute(&mut *c)
        .await?;
    sqlx::query("DELETE FROM tag WHERE id = ?")
        .bind(tag_id)
        .execute(c)
        .await?;
    Ok(())
}

/// Names of the tags explicitly rejected on `media_id`.
pub async fn rejected_tag_names(
    c: &mut SqliteConnection,
    media_id: i64,
) -> sqlx::Result<HashSet<String>> {
    let rows = sqlx::query(
        "SELECT tag.name FROM tag JOIN mediatagfeedback ON mediatagfeedback.tag_id = tag.id \
         WHERE mediatagfeedback.media_id = ? AND mediatagfeedback.accepted IS 0",
    )
    .bind(media_id)
    .fetch_all(&mut *c)
    .await?;
    let mut names: HashSet<String> = rows.iter().map(|r| r.get(0)).collect();
    let has_detached: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type='table' AND name='detached_tag_rejection')",
    )
    .fetch_one(&mut *c)
    .await?;
    if has_detached {
        names.extend(
            sqlx::query_scalar::<_, String>(
                "SELECT name FROM detached_tag_rejection WHERE media_id = ?",
            )
            .bind(media_id)
            .fetch_all(c)
            .await?,
        );
    }
    Ok(names)
}

/// The media's tag links, keyed by tag name.
pub async fn links_of_media(
    c: &mut SqliteConnection,
    media_id: i64,
) -> sqlx::Result<HashMap<String, TagLink>> {
    let rows = sqlx::query(
        "SELECT tag.id, tag.name, mediataglink.auto_score, mediataglink.auto_source \
         FROM tag JOIN mediataglink ON mediataglink.tag_id = tag.id \
         WHERE mediataglink.media_id = ?",
    )
    .bind(media_id)
    .fetch_all(&mut *c)
    .await?;
    Ok(rows
        .iter()
        .map(|r| {
            let link = TagLink {
                tag_id: r.get(0),
                name: r.get(1),
                auto_score: r.get(2),
                auto_source: r.get(3),
            };
            (link.name.clone(), link)
        })
        .collect())
}

/// Tag names of a media (for the XMP export).
pub async fn tag_names_of_media(
    c: &mut SqliteConnection,
    media_id: i64,
) -> sqlx::Result<Vec<String>> {
    let rows = sqlx::query(
        "SELECT tag.name FROM tag JOIN mediataglink ON mediataglink.tag_id = tag.id \
         WHERE mediataglink.media_id = ? ORDER BY tag.id",
    )
    .bind(media_id)
    .fetch_all(&mut *c)
    .await?;
    Ok(rows.iter().map(|r| r.get::<String, _>(0)).collect())
}

pub async fn delete_link(c: &mut SqliteConnection, media_id: i64, tag_id: i64) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM mediataglink WHERE media_id = ? AND tag_id = ?")
        .bind(media_id)
        .bind(tag_id)
        .execute(&mut *c)
        .await?;
    Ok(())
}

/// The id of the tag `name`, created when missing.
pub async fn tag_id_or_create(c: &mut SqliteConnection, name: &str) -> sqlx::Result<i64> {
    if let Some(id) = sqlx::query_scalar::<_, i64>("SELECT id FROM tag WHERE name = ?")
        .bind(name)
        .fetch_optional(&mut *c)
        .await?
    {
        return Ok(id);
    }
    let done = sqlx::query("INSERT INTO tag (name) VALUES (?)")
        .bind(name)
        .execute(&mut *c)
        .await?;
    Ok(done.last_insert_rowid())
}

/// Inserts the link or updates its auto score and source.
pub async fn put_auto_link(
    c: &mut SqliteConnection,
    media_id: i64,
    tag_id: i64,
    score: f64,
    source: &str,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO mediataglink (media_id, tag_id, auto_score, auto_source) VALUES (?, ?, ?, ?) \
         ON CONFLICT (media_id, tag_id) DO UPDATE SET auto_score = excluded.auto_score, \
         auto_source = excluded.auto_source",
    )
    .bind(media_id)
    .bind(tag_id)
    .bind(score)
    .bind(source)
    .execute(&mut *c)
    .await?;
    Ok(())
}

/// A `TaggingFeature` row. `ram_scores` is the stored JSON text.
#[derive(Debug, Clone, PartialEq)]
pub struct TaggingFeature {
    pub media_id: i64,
    pub recipe: String,
    pub source_mtime_ns: i64,
    pub source_size: i64,
    pub dimension: i64,
    pub vectors: Vec<u8>,
    pub ram_model: Option<String>,
    pub ram_scores: Option<String>,
}

pub async fn feature(
    c: &mut SqliteConnection,
    media_id: i64,
) -> sqlx::Result<Option<TaggingFeature>> {
    let row = sqlx::query(
        "SELECT media_id, recipe, source_mtime_ns, source_size, dimension, vectors, ram_model, \
         ram_scores FROM taggingfeature WHERE media_id = ?",
    )
    .bind(media_id)
    .fetch_optional(&mut *c)
    .await?;
    Ok(row.map(|r| TaggingFeature {
        media_id: r.get(0),
        recipe: r.get(1),
        source_mtime_ns: r.get(2),
        source_size: r.get(3),
        dimension: r.get(4),
        vectors: r.get(5),
        ram_model: r.get(6),
        ram_scores: r.get(7),
    }))
}

pub async fn put_feature(c: &mut SqliteConnection, f: &TaggingFeature) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO taggingfeature (media_id, recipe, source_mtime_ns, source_size, dimension, \
         vectors, ram_model, ram_scores) VALUES (?, ?, ?, ?, ?, ?, ?, ?) \
         ON CONFLICT (media_id) DO UPDATE SET recipe = excluded.recipe, \
         source_mtime_ns = excluded.source_mtime_ns, source_size = excluded.source_size, \
         dimension = excluded.dimension, vectors = excluded.vectors, \
         ram_model = excluded.ram_model, ram_scores = excluded.ram_scores",
    )
    .bind(f.media_id)
    .bind(&f.recipe)
    .bind(f.source_mtime_ns)
    .bind(f.source_size)
    .bind(f.dimension)
    .bind(&f.vectors)
    .bind(&f.ram_model)
    .bind(&f.ram_scores)
    .execute(&mut *c)
    .await?;
    Ok(())
}

/// One explicit feedback row joined with the media's tagging features
/// (`_learn_thresholds`): tag name, accepted, vectors blob, dimension.
pub type ClipFeedbackRow = (String, bool, Vec<u8>, i64);

/// `_learn_thresholds`' query: the newest 4000 feedback rows whose media
/// has features of `recipe`.
pub async fn clip_feedback(
    c: &mut SqliteConnection,
    recipe: &str,
) -> sqlx::Result<Vec<ClipFeedbackRow>> {
    let rows = sqlx::query(
        "SELECT tag.name, mediatagfeedback.accepted, taggingfeature.vectors, taggingfeature.dimension \
         FROM tag JOIN mediatagfeedback ON mediatagfeedback.tag_id = tag.id \
         JOIN taggingfeature ON taggingfeature.media_id = mediatagfeedback.media_id \
         WHERE taggingfeature.recipe = ? ORDER BY mediatagfeedback.updated_at DESC LIMIT 4000",
    )
    .bind(recipe)
    .fetch_all(&mut *c)
    .await?;
    Ok(rows
        .iter()
        .map(|r| (r.get(0), r.get(1), r.get(2), r.get(3)))
        .collect())
}

/// `_learn_ram_thresholds`' query: tag name, accepted, `ram_scores` JSON.
pub async fn ram_feedback(
    c: &mut SqliteConnection,
    ram_model: &str,
) -> sqlx::Result<Vec<(String, bool, Option<String>)>> {
    let rows = sqlx::query(
        "SELECT tag.name, mediatagfeedback.accepted, taggingfeature.ram_scores \
         FROM tag JOIN mediatagfeedback ON mediatagfeedback.tag_id = tag.id \
         JOIN taggingfeature ON taggingfeature.media_id = mediatagfeedback.media_id \
         WHERE taggingfeature.ram_model = ? ORDER BY mediatagfeedback.updated_at DESC LIMIT 4000",
    )
    .bind(ram_model)
    .fetch_all(&mut *c)
    .await?;
    Ok(rows
        .iter()
        .map(|r| (r.get(0), r.get(1), r.get(2)))
        .collect())
}

/// The fields `export_sidecar` reads from `Media` and its `ExifData`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SidecarFields {
    pub path: String,
    pub rating: Option<i64>,
    pub is_favorite: bool,
    pub label: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    /// Stored JSON text.
    pub xmp_state: Option<String>,
    /// `(lat, lon, city, country, location_set_manually, extracted)`.
    pub exif: Option<SidecarExif>,
}

pub type SidecarExif = (
    Option<f64>,
    Option<f64>,
    Option<String>,
    Option<String>,
    bool,
    bool,
);

pub async fn sidecar_fields(
    c: &mut SqliteConnection,
    media_id: i64,
) -> sqlx::Result<Option<SidecarFields>> {
    let Some(r) = sqlx::query(
        "SELECT path, rating, is_favorite, label, title, description, xmp_state FROM media WHERE id = ?",
    )
    .bind(media_id)
    .fetch_optional(&mut *c)
    .await?
    else {
        return Ok(None);
    };
    let exif = sqlx::query(
        "SELECT lat, lon, city, country, location_set_manually, extracted FROM exifdata \
         WHERE media_id = ? ORDER BY id LIMIT 1",
    )
    .bind(media_id)
    .fetch_optional(&mut *c)
    .await?
    .map(|e| (e.get(0), e.get(1), e.get(2), e.get(3), e.get(4), e.get(5)));
    Ok(Some(SidecarFields {
        path: r.get(0),
        rating: r.get(1),
        is_favorite: r.get(2),
        label: r.get(3),
        title: r.get(4),
        description: r.get(5),
        xmp_state: r.get(6),
        exif,
    }))
}

/// Names of the people on a media, through faces and manual links.
pub async fn person_names_of_media(
    c: &mut SqliteConnection,
    media_id: i64,
) -> sqlx::Result<Vec<String>> {
    let rows = sqlx::query(
        "SELECT person.name FROM person JOIN face ON face.person_id = person.id WHERE face.media_id = ? \
         UNION SELECT person.name FROM person JOIN personmedialink \
         ON personmedialink.person_id = person.id WHERE personmedialink.media_id = ?",
    )
    .bind(media_id)
    .bind(media_id)
    .fetch_all(&mut *c)
    .await?;
    Ok(rows
        .iter()
        .filter_map(|r| r.get::<Option<String>, _>(0))
        .collect())
}

pub async fn set_xmp_state(
    c: &mut SqliteConnection,
    media_id: i64,
    state: &str,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE media SET xmp_state = ? WHERE id = ?")
        .bind(state)
        .bind(media_id)
        .execute(&mut *c)
        .await?;
    Ok(())
}
