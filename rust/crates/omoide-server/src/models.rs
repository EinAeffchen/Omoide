//! Response models (`app/schemas/*` and the SQLModel tables as FastAPI
//! serializes them) and the queries that load them. The SQL follows what
//! SQLAlchemy emits for the Python routes (captured on a profile copy), so
//! SQLite returns rows in the same order.

use serde::Serialize;
use serde_json::Value;
use sqlx::SqliteConnection;

use crate::pyjson::{opt_py_dt, py_dt, utc_dt};

/// `media` columns of [`MediaPreview`].
pub const PREVIEW_COLUMNS: &str = "media.id, media.filename, media.duration, media.width, \
     media.height, media.views, media.path, media.inserted_at, media.created_at, \
     media.thumbnail_path, media.size, media.is_favorite";

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct MediaPreviewRow {
    pub id: i64,
    pub filename: String,
    pub duration: Option<f64>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub views: i64,
    pub path: String,
    pub inserted_at: String,
    pub created_at: String,
    pub thumbnail_path: Option<String>,
    pub size: Option<i64>,
    pub is_favorite: bool,
}

/// `MediaPreview`.
#[derive(Debug, Clone, Serialize)]
pub struct MediaPreview {
    pub id: i64,
    pub filename: String,
    pub duration: Option<f64>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub views: i64,
    pub path: String,
    /// A record timestamp: UTC, marked `Z` (Q6).
    pub inserted_at: String,
    /// The capture time: naive wall clock.
    pub created_at: String,
    pub thumbnail_path: Option<String>,
    pub size: Option<i64>,
    pub is_favorite: bool,
}

impl From<MediaPreviewRow> for MediaPreview {
    fn from(r: MediaPreviewRow) -> MediaPreview {
        MediaPreview {
            id: r.id,
            filename: r.filename,
            duration: r.duration,
            width: r.width,
            height: r.height,
            views: r.views,
            path: r.path,
            inserted_at: utc_dt(&r.inserted_at),
            created_at: py_dt(&r.created_at),
            thumbnail_path: r.thumbnail_path,
            size: r.size,
            is_favorite: r.is_favorite,
        }
    }
}

/// `CursorPage` of media previews.
#[derive(Debug, Serialize)]
pub struct CursorPage<T: Serialize> {
    pub items: Vec<T>,
    pub next_cursor: Option<String>,
}

/// `FaceRead`.
#[derive(Debug, Clone, Serialize)]
pub struct FaceRead {
    pub id: i64,
    pub media_id: i64,
    pub thumbnail_path: Option<String>,
    pub similarity: Option<f64>,
    pub timestamp: Option<f64>,
}

/// The `face` table as FastAPI serializes the SQLModel (`list[Face]`).
#[derive(Debug, Clone, Serialize)]
pub struct Face {
    pub id: i64,
    pub thumbnail_path: Option<String>,
    pub timestamp: Option<f64>,
    pub frontality: Option<f64>,
    pub person_id: Option<i64>,
    pub media_id: i64,
    pub bbox: Value,
    pub det_score: Option<f64>,
}

pub const FACE_COLUMNS: &str = "face.id, face.media_id, face.person_id, face.thumbnail_path, \
     face.bbox, face.timestamp, face.det_score, face.frontality";

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct FaceRow {
    pub id: i64,
    pub media_id: i64,
    pub person_id: Option<i64>,
    pub thumbnail_path: Option<String>,
    pub bbox: Option<String>,
    pub timestamp: Option<f64>,
    pub det_score: Option<f64>,
    pub frontality: Option<f64>,
}

impl FaceRow {
    pub fn read(&self) -> FaceRead {
        FaceRead {
            id: self.id,
            media_id: self.media_id,
            thumbnail_path: self.thumbnail_path.clone(),
            similarity: None,
            timestamp: self.timestamp,
        }
    }

    pub fn model(&self) -> Face {
        Face {
            id: self.id,
            thumbnail_path: self.thumbnail_path.clone(),
            timestamp: self.timestamp,
            frontality: self.frontality,
            person_id: self.person_id,
            media_id: self.media_id,
            bbox: self
                .bbox
                .as_deref()
                .and_then(|t| serde_json::from_str::<[f64; 4]>(t).ok())
                .map(|coords| Value::from(coords.map(|n| n as i64)))
                .unwrap_or_else(|| Value::Array(vec![])),
            det_score: self.det_score,
        }
    }
}

/// Faces by a `WHERE` clause on `face` with one id bind.
pub async fn faces_where(
    c: &mut SqliteConnection,
    condition: &str,
    id: i64,
) -> sqlx::Result<Vec<FaceRow>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {FACE_COLUMNS} FROM face WHERE {condition}"
    )))
    .bind(id)
    .fetch_all(c)
    .await
}

/// `TagSimple` (and the `Tag` table, which serializes the same fields).
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct TagSimple {
    pub id: i64,
    pub name: String,
}

/// `media.tags` as the lazy relationship load reads it.
pub async fn media_tags(c: &mut SqliteConnection, media_id: i64) -> sqlx::Result<Vec<TagSimple>> {
    sqlx::query_as(
        "SELECT tag.id, tag.name FROM tag, mediataglink \
         WHERE ? = mediataglink.media_id AND tag.id = mediataglink.tag_id",
    )
    .bind(media_id)
    .fetch_all(c)
    .await
}

/// `PersonInScene`.
#[derive(Debug, Clone, Serialize)]
pub struct PersonInScene {
    pub id: i64,
    pub name: Option<String>,
    pub profile_face_id: Option<i64>,
    pub profile_thumbnail: Option<String>,
}

/// `SceneRead`.
#[derive(Debug, Clone, Serialize)]
pub struct SceneRead {
    pub id: i64,
    pub start_time: f64,
    pub end_time: f64,
    pub thumbnail_path: Option<String>,
    pub description: Option<String>,
    pub persons: Vec<PersonInScene>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct SceneRow {
    pub id: i64,
    pub media_id: i64,
    pub start_time: f64,
    pub end_time: f64,
    pub thumbnail_path: Option<String>,
    pub description: Option<String>,
}

pub const SCENE_COLUMNS: &str = "scene.id, scene.media_id, scene.start_time, scene.end_time, \
     scene.thumbnail_path, scene.description";

impl SceneRow {
    pub fn read(&self, persons: Vec<PersonInScene>) -> SceneRead {
        SceneRead {
            id: self.id,
            start_time: self.start_time,
            end_time: self.end_time,
            thumbnail_path: self.thumbnail_path.clone(),
            description: self.description.clone(),
            persons,
        }
    }
}

/// `MediaRead`: the media with its faces, scenes and tags (`persons` is
/// never filled in Python).
#[derive(Debug, Clone, Serialize)]
pub struct MediaRead {
    pub id: i64,
    pub path: String,
    pub filename: String,
    pub size: Option<i64>,
    pub duration: Option<f64>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub views: i64,
    pub inserted_at: String,
    pub created_at: String,
    pub faces: Vec<FaceRead>,
    pub persons: Vec<Value>,
    pub scenes: Vec<SceneRead>,
    pub tags: Vec<TagSimple>,
    pub extracted_scenes: bool,
    pub thumbnail_path: Option<String>,
    pub is_favorite: bool,
    pub rating: Option<i64>,
    pub label: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub derived_from_id: Option<i64>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct MediaReadRow {
    pub id: i64,
    pub path: String,
    pub filename: String,
    pub size: Option<i64>,
    pub duration: Option<f64>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub views: i64,
    pub inserted_at: String,
    pub created_at: String,
    pub extracted_scenes: bool,
    pub thumbnail_path: Option<String>,
    pub is_favorite: bool,
    pub rating: Option<i64>,
    pub label: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub derived_from_id: Option<i64>,
}

const MEDIA_READ_COLUMNS: &str = "media.id, media.path, media.filename, media.size, \
     media.duration, media.width, media.height, media.views, media.inserted_at, \
     media.created_at, media.extracted_scenes, media.thumbnail_path, media.is_favorite, \
     media.rating, media.label, media.title, media.description, media.derived_from_id";

pub async fn media_read_row(
    c: &mut SqliteConnection,
    media_id: i64,
) -> sqlx::Result<Option<MediaReadRow>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {MEDIA_READ_COLUMNS} FROM media WHERE media.id = ?"
    )))
    .bind(media_id)
    .fetch_optional(c)
    .await
}

/// `MediaRead.model_validate(media)`: the relationships load lazily
/// (faces, scenes, then tags, in the order pydantic reads the fields).
pub async fn media_read(c: &mut SqliteConnection, row: MediaReadRow) -> sqlx::Result<MediaRead> {
    Ok(media_read_with_faces(c, row).await?.0)
}

/// The detail view also needs the assigned person and bounding box for each
/// crop. Return the same rows used to populate the lightweight face list.
pub(crate) async fn media_read_with_faces(
    c: &mut SqliteConnection,
    row: MediaReadRow,
) -> sqlx::Result<(MediaRead, Vec<FaceRow>)> {
    let faces = faces_where(c, "? = face.media_id", row.id).await?;
    let scenes: Vec<SceneRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {SCENE_COLUMNS} FROM scene WHERE ? = scene.media_id"
    )))
    .bind(row.id)
    .fetch_all(&mut *c)
    .await?;
    let tags = media_tags(c, row.id).await?;
    let media = MediaRead {
        id: row.id,
        path: row.path,
        filename: row.filename,
        size: row.size,
        duration: row.duration,
        width: row.width,
        height: row.height,
        views: row.views,
        inserted_at: utc_dt(&row.inserted_at),
        created_at: py_dt(&row.created_at),
        faces: faces.iter().map(FaceRow::read).collect(),
        persons: Vec::new(),
        scenes: scenes.iter().map(|s| s.read(Vec::new())).collect(),
        tags,
        extracted_scenes: row.extracted_scenes,
        thumbnail_path: row.thumbnail_path,
        is_favorite: row.is_favorite,
        rating: row.rating,
        label: row.label,
        title: row.title,
        description: row.description,
        derived_from_id: row.derived_from_id,
    };
    Ok((media, faces))
}

/// `PersonRead`.
#[derive(Debug, Clone, Serialize)]
pub struct PersonRead {
    pub id: i64,
    pub name: Option<String>,
    pub profile_face: Option<FaceRead>,
    pub appearance_count: Option<i64>,
    pub is_favorite: bool,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PersonRow {
    pub id: i64,
    pub name: Option<String>,
    pub is_favorite: bool,
    pub profile_face_id: Option<i64>,
    pub appearance_count: Option<i64>,
}

pub const PERSON_COLUMNS: &str =
    "person.id, person.name, person.is_favorite, person.profile_face_id, person.appearance_count";

/// The persons' profile faces (`Person.profile_face`, loaded with
/// `selectin`), as `PersonRead`s in the given order.
pub async fn person_reads(
    c: &mut SqliteConnection,
    persons: &[PersonRow],
) -> sqlx::Result<Vec<PersonRead>> {
    let ids: Vec<i64> = persons.iter().filter_map(|p| p.profile_face_id).collect();
    let mut faces = std::collections::HashMap::new();
    if !ids.is_empty() {
        let mut q = sqlx::QueryBuilder::<sqlx::Sqlite>::new(format!(
            "SELECT {FACE_COLUMNS} FROM face WHERE face.id IN ("
        ));
        let mut list = q.separated(", ");
        for id in &ids {
            list.push_bind(*id);
        }
        q.push(")");
        let rows: Vec<FaceRow> = q.build_query_as().fetch_all(&mut *c).await?;
        faces = rows.into_iter().map(|f| (f.id, f)).collect();
    }
    Ok(persons
        .iter()
        .map(|p| PersonRead {
            id: p.id,
            name: p.name.clone(),
            profile_face: p
                .profile_face_id
                .and_then(|id| faces.get(&id))
                .map(FaceRow::read),
            appearance_count: p.appearance_count,
            is_favorite: p.is_favorite,
        })
        .collect())
}

/// The `exifdata` table (`ExifData`).
#[derive(Debug, Clone, Serialize)]
pub struct ExifData {
    pub id: i64,
    pub media_id: i64,
    pub make: Option<String>,
    pub model: Option<String>,
    pub timestamp: Option<String>,
    pub iso: Option<i64>,
    pub exposure_time: Option<String>,
    pub aperture: Option<String>,
    pub focal_length: Option<f64>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub location_set_manually: bool,
    pub extracted: bool,
    pub city: Option<String>,
    pub country: Option<String>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct ExifRow {
    id: i64,
    media_id: i64,
    make: Option<String>,
    model: Option<String>,
    timestamp: Option<String>,
    iso: Option<i64>,
    exposure_time: Option<String>,
    aperture: Option<String>,
    focal_length: Option<f64>,
    lat: Option<f64>,
    lon: Option<f64>,
    location_set_manually: bool,
    extracted: bool,
    city: Option<String>,
    country: Option<String>,
}

/// `select(ExifData).where(ExifData.media_id == media_id).first()`.
pub async fn exif_of(c: &mut SqliteConnection, media_id: i64) -> sqlx::Result<Option<ExifData>> {
    let row: Option<ExifRow> = sqlx::query_as(
        "SELECT exifdata.id, exifdata.media_id, exifdata.make, exifdata.model, \
         exifdata.timestamp, exifdata.iso, exifdata.exposure_time, exifdata.aperture, \
         exifdata.focal_length, exifdata.lat, exifdata.lon, exifdata.location_set_manually, \
         exifdata.extracted, exifdata.city, exifdata.country \
         FROM exifdata WHERE exifdata.media_id = ? LIMIT 1",
    )
    .bind(media_id)
    .fetch_optional(c)
    .await?;
    Ok(row.map(|r| ExifData {
        id: r.id,
        media_id: r.media_id,
        make: r.make,
        model: r.model,
        timestamp: opt_py_dt(r.timestamp.as_deref()),
        iso: r.iso,
        exposure_time: r.exposure_time,
        aperture: r.aperture,
        focal_length: r.focal_length,
        lat: r.lat,
        lon: r.lon,
        location_set_manually: r.location_set_manually,
        extracted: r.extracted,
        city: r.city,
        country: r.country,
    }))
}

/// The `processingtask` table as a launch returns it (`ProcessingTask`).
#[derive(Debug, Clone, Serialize)]
pub struct ProcessingTask {
    pub id: String,
    pub task_type: String,
    pub status: String,
    pub total: i64,
    pub processed: i64,
    pub created_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
}

impl From<omoide_db::repo::tasks::TaskRow> for ProcessingTask {
    fn from(t: omoide_db::repo::tasks::TaskRow) -> ProcessingTask {
        ProcessingTask {
            id: t.id,
            task_type: t.task_type,
            status: t.status,
            total: t.total,
            processed: t.processed,
            created_at: utc_dt(&t.created_at),
            started_at: t.started_at.as_deref().map(utc_dt),
            finished_at: t.finished_at.as_deref().map(utc_dt),
        }
    }
}

/// Every `media` column, in the `Media` table's order (what SQLAlchemy
/// selects for `select(Media)`).
pub const MEDIA_COLUMNS: &str = "media.id, media.path, media.filename, media.thumbnail_path, \
     media.size, media.duration, media.width, media.height, media.views, media.inserted_at, \
     media.created_at, media.faces_extracted, media.embeddings_created, media.ran_auto_tagging, \
     media.extracted_scenes, media.missing_since, media.missing_confirmed, \
     media.processing_error, media.is_favorite, media.rating, media.label, media.title, \
     media.description, media.xmp_state, media.derived_from_id, media.phash, \
     media.laplacian_score";

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct MediaRow {
    pub id: i64,
    pub path: String,
    pub filename: String,
    pub thumbnail_path: Option<String>,
    pub size: Option<i64>,
    pub duration: Option<f64>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub views: i64,
    pub inserted_at: String,
    pub created_at: String,
    pub faces_extracted: bool,
    pub embeddings_created: bool,
    pub ran_auto_tagging: bool,
    pub extracted_scenes: bool,
    pub missing_since: Option<String>,
    pub missing_confirmed: bool,
    pub processing_error: Option<String>,
    pub is_favorite: bool,
    pub rating: Option<i64>,
    pub label: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub xmp_state: Option<String>,
    pub derived_from_id: Option<i64>,
    pub phash: Option<String>,
    pub laplacian_score: Option<f64>,
}

/// The `Media` table as FastAPI serializes it (no relationships).
#[derive(Debug, Clone, Serialize)]
pub struct Media {
    pub id: i64,
    pub path: String,
    pub filename: String,
    pub thumbnail_path: Option<String>,
    pub size: Option<i64>,
    pub duration: Option<f64>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub views: i64,
    /// A record timestamp: UTC, marked `Z` (Q6).
    pub inserted_at: String,
    pub created_at: String,
    pub faces_extracted: bool,
    pub embeddings_created: bool,
    pub ran_auto_tagging: bool,
    pub extracted_scenes: bool,
    /// A record timestamp: UTC, marked `Z` (Q6).
    pub missing_since: Option<String>,
    pub missing_confirmed: bool,
    pub processing_error: Option<String>,
    pub is_favorite: bool,
    pub rating: Option<i64>,
    pub label: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub xmp_state: Value,
    pub derived_from_id: Option<i64>,
    pub phash: Option<String>,
    pub laplacian_score: Option<f64>,
}

impl From<MediaRow> for Media {
    fn from(r: MediaRow) -> Media {
        Media {
            id: r.id,
            path: r.path,
            filename: r.filename,
            thumbnail_path: r.thumbnail_path,
            size: r.size,
            duration: r.duration,
            width: r.width,
            height: r.height,
            views: r.views,
            inserted_at: utc_dt(&r.inserted_at),
            created_at: py_dt(&r.created_at),
            faces_extracted: r.faces_extracted,
            embeddings_created: r.embeddings_created,
            ran_auto_tagging: r.ran_auto_tagging,
            extracted_scenes: r.extracted_scenes,
            missing_since: r.missing_since.as_deref().map(utc_dt),
            missing_confirmed: r.missing_confirmed,
            processing_error: r.processing_error,
            is_favorite: r.is_favorite,
            rating: r.rating,
            label: r.label,
            title: r.title,
            description: r.description,
            // SQLAlchemy's `JSON` column: the stored text parsed (SQL NULL
            // and JSON `null` both read as None)
            xmp_state: r
                .xmp_state
                .as_deref()
                .and_then(|t| serde_json::from_str(t).ok())
                .unwrap_or(Value::Null),
            derived_from_id: r.derived_from_id,
            phash: r.phash,
            laplacian_score: r.laplacian_score,
        }
    }
}

/// `PersonReadSimple`.
#[derive(Debug, Clone, Serialize)]
pub struct PersonReadSimple {
    pub id: i64,
    pub name: Option<String>,
    pub profile_face: Option<FaceRead>,
}

impl From<PersonRead> for PersonReadSimple {
    fn from(p: PersonRead) -> PersonReadSimple {
        PersonReadSimple {
            id: p.id,
            name: p.name,
            profile_face: p.profile_face,
        }
    }
}

/// `TagRead`: the tag with its `selectin`-loaded media and persons.
#[derive(Debug, Clone, Serialize)]
pub struct TagRead {
    pub id: i64,
    pub name: String,
    pub media: Vec<Media>,
    pub persons: Vec<PersonReadSimple>,
}

/// SQLAlchemy's `selectin` loader batch size.
const SELECTIN_CHUNK: usize = 500;

#[derive(sqlx::FromRow)]
struct TagPersonRow {
    tag_1_id: i64,
    #[sqlx(flatten)]
    person: PersonRow,
}

#[derive(sqlx::FromRow)]
struct TagMediaRow {
    tag_1_id: i64,
    #[sqlx(flatten)]
    media: MediaRow,
}

/// `TagRead`s of the tags, in their order: `Tag.persons` then `Tag.media`
/// (both `lazy="selectin"`, in SQLAlchemy's statements and batches), then
/// the persons' profile faces.
pub async fn tag_reads(c: &mut SqliteConnection, tags: &[TagSimple]) -> sqlx::Result<Vec<TagRead>> {
    read_tags(c, tags, false).await
}

#[derive(Debug, Serialize)]
pub struct TagSearchHit {
    #[serde(flatten)]
    pub tag: TagRead,
    pub media_count: i64,
    pub person_count: i64,
}

pub async fn tag_search_reads(
    c: &mut SqliteConnection,
    tags: &[TagSimple],
) -> sqlx::Result<Vec<TagSearchHit>> {
    let previews = read_tags(c, tags, true).await?;
    let ids: Vec<i64> = tags.iter().map(|tag| tag.id).collect();
    let counts: std::collections::HashMap<i64, (i64, i64)> = sqlx::query_as::<_, (i64, i64, i64)>(
        "SELECT id, (SELECT count(*) FROM mediataglink WHERE tag_id = tag.id),
           (SELECT count(*) FROM persontaglink WHERE tag_id = tag.id)
           FROM tag WHERE id IN (SELECT value FROM json_each(?))",
    )
    .bind(serde_json::json!(ids).to_string())
    .fetch_all(c)
    .await?
    .into_iter()
    .map(|(id, media, persons)| (id, (media, persons)))
    .collect();
    Ok(previews
        .into_iter()
        .map(|tag| {
            let (media_count, person_count) = counts.get(&tag.id).copied().unwrap_or_default();
            TagSearchHit {
                tag,
                media_count,
                person_count,
            }
        })
        .collect())
}

async fn read_tags(
    c: &mut SqliteConnection,
    tags: &[TagSimple],
    previews_only: bool,
) -> sqlx::Result<Vec<TagRead>> {
    use std::collections::HashMap;
    let mut persons: HashMap<i64, Vec<PersonRow>> = HashMap::new();
    let mut media: HashMap<i64, Vec<MediaRow>> = HashMap::new();
    for chunk in tags.chunks(SELECTIN_CHUNK) {
        let mut q = sqlx::QueryBuilder::<sqlx::Sqlite>::new(format!(
            "SELECT tag_1.id AS tag_1_id, {PERSON_COLUMNS} FROM tag AS tag_1 \
             JOIN persontaglink AS persontaglink_1 ON tag_1.id = persontaglink_1.tag_id \
             JOIN person ON person.id = persontaglink_1.person_id WHERE tag_1.id IN ("
        ));
        let mut list = q.separated(", ");
        for t in chunk {
            list.push_bind(t.id);
        }
        q.push(")");
        if previews_only {
            q.push(
                " AND person.id IN (SELECT person_id FROM persontaglink
                    WHERE tag_id = tag_1.id ORDER BY person_id LIMIT 4)
                    ORDER BY tag_1.id, person.id",
            );
        }
        let rows: Vec<TagPersonRow> = q.build_query_as().fetch_all(&mut *c).await?;
        for r in rows {
            persons.entry(r.tag_1_id).or_default().push(r.person);
        }
    }
    for chunk in tags.chunks(SELECTIN_CHUNK) {
        let mut q = sqlx::QueryBuilder::<sqlx::Sqlite>::new(format!(
            "SELECT tag_1.id AS tag_1_id, {MEDIA_COLUMNS} FROM tag AS tag_1 \
             JOIN mediataglink AS mediataglink_1 ON tag_1.id = mediataglink_1.tag_id \
             JOIN media ON media.id = mediataglink_1.media_id WHERE tag_1.id IN ("
        ));
        let mut list = q.separated(", ");
        for t in chunk {
            list.push_bind(t.id);
        }
        q.push(")");
        if previews_only {
            q.push(
                " AND media.id IN (SELECT media_id FROM mediataglink
                    WHERE tag_id = tag_1.id ORDER BY media_id LIMIT 4)
                    ORDER BY tag_1.id, media.id",
            );
        }
        let rows: Vec<TagMediaRow> = q.build_query_as().fetch_all(&mut *c).await?;
        for r in rows {
            media.entry(r.tag_1_id).or_default().push(r.media);
        }
    }
    // `Person.profile_face` (selectin) over every loaded person at once
    let all: Vec<PersonRow> = tags
        .iter()
        .flat_map(|t| persons.get(&t.id).cloned().unwrap_or_default())
        .collect();
    let mut reads = person_reads(c, &all).await?.into_iter();
    Ok(tags
        .iter()
        .map(|t| TagRead {
            id: t.id,
            name: t.name.clone(),
            persons: persons
                .get(&t.id)
                .map(|ps| {
                    ps.iter()
                        .filter_map(|_| reads.next().map(PersonReadSimple::from))
                        .collect()
                })
                .unwrap_or_default(),
            media: media
                .remove(&t.id)
                .unwrap_or_default()
                .into_iter()
                .map(Media::from)
                .collect(),
        })
        .collect())
}

/// `SceneSearchResult`.
#[derive(Debug, Clone, Serialize)]
pub struct SceneSearchResult {
    pub scene_id: i64,
    pub media_id: i64,
    pub media_filename: String,
    pub media_thumbnail_path: Option<String>,
    pub scene_thumbnail_path: Option<String>,
    pub start_time: f64,
    pub end_time: Option<f64>,
    pub distance: f64,
}

/// The `person` table as FastAPI serializes the SQLModel (`Person`).
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Person {
    pub id: i64,
    pub name: Option<String>,
    pub age: Option<i64>,
    pub gender: Option<String>,
    pub views: Option<i64>,
    pub is_favorite: bool,
    pub profile_face_id: Option<i64>,
    pub appearance_count: Option<i64>,
}

/// `session.get(Person, id)` after a refresh.
pub async fn person_model(
    c: &mut SqliteConnection,
    person_id: i64,
) -> sqlx::Result<Option<Person>> {
    sqlx::query_as(
        "SELECT person.id, person.name, person.age, person.gender, person.views, \
         person.is_favorite, person.profile_face_id, person.appearance_count \
         FROM person WHERE person.id = ?",
    )
    .bind(person_id)
    .fetch_optional(c)
    .await
}

/// `PersonRow` of one person.
pub async fn person_row(
    c: &mut SqliteConnection,
    person_id: i64,
) -> sqlx::Result<Option<PersonRow>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {PERSON_COLUMNS} FROM person WHERE person.id = ?"
    )))
    .bind(person_id)
    .fetch_optional(c)
    .await
}

/// `PersonMedia`.
#[derive(Debug, Clone, Serialize)]
pub struct PersonMedia {
    pub is_favorite: bool,
    pub id: i64,
    pub path: String,
    pub duration: Option<f64>,
    pub filename: String,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub thumbnail_path: Option<String>,
}

impl From<MediaRow> for PersonMedia {
    fn from(r: MediaRow) -> PersonMedia {
        PersonMedia {
            is_favorite: r.is_favorite,
            id: r.id,
            path: r.path,
            duration: r.duration,
            filename: r.filename,
            width: r.width,
            height: r.height,
            thumbnail_path: r.thumbnail_path,
        }
    }
}

/// Rows by an `id IN (…)` list (`column` is the qualified id column);
/// no query for an empty list.
pub async fn rows_by_ids<T>(
    c: &mut SqliteConnection,
    select_from: &str,
    column: &str,
    ids: &[i64],
) -> sqlx::Result<Vec<T>>
where
    T: for<'r> sqlx::FromRow<'r, sqlx::sqlite::SqliteRow> + Send + Unpin,
{
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut q =
        sqlx::QueryBuilder::<sqlx::Sqlite>::new(format!("{select_from} WHERE {column} IN ("));
    let mut list = q.separated(", ");
    for id in ids {
        list.push_bind(*id);
    }
    q.push(")");
    q.build_query_as().fetch_all(c).await
}
