//! Schema migrations: a 1:1 port of the 18 Alembic revisions in
//! `alembic/versions/` (PLAN.md §6.3, decision Q2).
//!
//! `alembic_version` stays the only version record, so Python and Rust can
//! open each other's databases during the transition. Every statement is the
//! exact DDL SQLAlchemy/Alembic emits for SQLite, so a fresh database migrated
//! by Rust has the same `sqlite_master` text as one migrated by Python
//! (checked against `docs/rust-port/schema/alembic_head_full.sql`). The
//! inspector checks of the conditional Python migrations are ported as well,
//! which is what makes drifted databases (tables from `create_all`) upgrade.
//!
//! Differences to Python (findings log): each revision runs in its own
//! transaction, so a failing revision is rolled back instead of leaving a
//! half-applied state. Startup requires a supported, successfully migrated
//! database before it initializes the runtime vector tables.

use sqlx::{Connection, SqliteConnection, SqlitePool};
use std::collections::HashSet;

/// Alembic head this build migrates to.
pub const ALEMBIC_HEAD: &str = "f0a1b2c3d4e5";

/// The revision chain, oldest first: `(revision, file name)`.
pub const REVISIONS: [(&str, &str); 18] = [
    ("92f7ecebc445", "07e41014ba49_initial_migration"),
    ("7b61f855d2b3", "7b61f855d2b3_add_missing_flags"),
    ("4472c47816da", "4472c47816da_remove_person_similarity"),
    ("94d1f4d9ef32", "94d1f4d9ef32_add_person_relationship"),
    ("70b51c6758b2", "70b51c6758b2_add_duplicateignore"),
    ("71b51c6758b2", "70b51c6758b2_remove_broken_status"),
    ("c13f0d6d8e11", "c13f0d6d8e11_add_person_media_link"),
    ("a1b2c3d4e5f6", "a1b2c3d4e5f6_add_laplacian_score"),
    ("b2c3d4e5f6a7", "b2c3d4e5f6a7_add_processing_error"),
    ("d1e2f3a4b5c6", "d1e2f3a4b5c6_add_face_timestamp"),
    ("e5f6a7b8c9d0", "e5f6a7b8c9d0_add_albums_events_places"),
    ("f7a8b9c0d1e2", "f7a8b9c0d1e2_add_face_quality_columns"),
    ("a3b4c5d6e7f8", "a3b4c5d6e7f8_add_face_media_id_index"),
    ("b4c5d6e7f8a9", "b4c5d6e7f8a9_add_event_title_is_custom"),
    (
        "c5d6e7f8a9b0",
        "c5d6e7f8a9b0_add_link_table_reverse_indexes",
    ),
    ("d6e7f8a9b0c1", "d6e7f8a9b0c1_add_exif_manual_location"),
    ("e8f9a0b1c2d3", "e8f9a0b1c2d3_add_xmp_interop"),
    ("f0a1b2c3d4e5", "f0a1b2c3d4e5_add_tagging_feedback"),
];

/// What [`run_migrations`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationReport {
    /// `alembic_version` before (None: new database).
    pub from: Option<String>,
    /// `alembic_version` after.
    pub to: Option<String>,
    /// Revisions applied, in order.
    pub applied: Vec<&'static str>,
}

#[derive(Debug, thiserror::Error)]
pub enum MigrationError {
    #[error(
        "database revision {0} is unsupported by this build. Use an Omoide version that supports this revision"
    )]
    UnknownRevision(String),
    #[error(
        "database has multiple Alembic revisions ({0:?}). Open a verified backup or contact support"
    )]
    MultipleRevisions(Vec<String>),
    #[error("migration {revision} failed: {source}")]
    Failed {
        revision: &'static str,
        #[source]
        source: sqlx::Error,
    },
    #[error("could not initialize the vector tables: {0}")]
    VectorTables(#[source] sqlx::Error),
    #[error(transparent)]
    Sql(#[from] sqlx::Error),
}

const VERSION_TABLE: &str = "CREATE TABLE alembic_version (\n\tversion_num VARCHAR(32) NOT NULL, \n\tCONSTRAINT alembic_version_pkc PRIMARY KEY (version_num)\n)";

/// `alembic upgrade head`. Returns an error for an unknown revision or a failed
/// step (that step is rolled back; earlier steps stay applied).
pub async fn run_migrations(
    pool: &SqlitePool,
    clip_dim: usize,
) -> Result<MigrationReport, MigrationError> {
    run_migrations_to(pool, ALEMBIC_HEAD, clip_dim).await
}

/// `alembic upgrade <target>`: applies the revisions after the current one up to
/// and including `target` (no-op when the database is already past it).
pub async fn run_migrations_to(
    pool: &SqlitePool,
    target: &str,
    clip_dim: usize,
) -> Result<MigrationReport, MigrationError> {
    let end = REVISIONS
        .iter()
        .position(|(r, _)| *r == target)
        .ok_or_else(|| MigrationError::UnknownRevision(target.to_owned()))?;
    let mut conn = pool.acquire().await?;
    let conn: &mut SqliteConnection = &mut conn;

    if !table_names(conn).await?.contains("alembic_version") {
        sqlx::raw_sql(VERSION_TABLE).execute(&mut *conn).await?;
    }
    let versions: Vec<String> = sqlx::query_scalar("SELECT version_num FROM alembic_version")
        .fetch_all(&mut *conn)
        .await?;
    if versions.len() > 1 {
        return Err(MigrationError::MultipleRevisions(versions));
    }
    let from = versions.into_iter().next();

    let start = match &from {
        None => 0,
        Some(rev) => match REVISIONS.iter().position(|(r, _)| r == rev) {
            Some(i) => i + 1,
            None => return Err(MigrationError::UnknownRevision(rev.clone())),
        },
    };

    let mut current = from.clone();
    let mut applied = Vec::new();
    for &(revision, _) in REVISIONS.get(start..=end).unwrap_or_default() {
        let mut tx = conn.begin().await?;
        let step = async {
            upgrade(&mut tx, revision, clip_dim).await?;
            match &current {
                None => {
                    sqlx::query("INSERT INTO alembic_version (version_num) VALUES (?)")
                        .bind(revision)
                        .execute(&mut *tx)
                        .await?;
                }
                Some(prev) => {
                    sqlx::query(
                        "UPDATE alembic_version SET version_num=? WHERE alembic_version.version_num = ?",
                    )
                    .bind(revision)
                    .bind(prev)
                    .execute(&mut *tx)
                    .await?;
                }
            }
            Ok::<(), sqlx::Error>(())
        }
        .await;
        match step {
            Ok(()) => tx.commit().await?,
            Err(source) => {
                tx.rollback().await?;
                return Err(MigrationError::Failed { revision, source });
            }
        }
        tracing::info!("Running upgrade {:?} -> {revision}", current);
        current = Some(revision.to_owned());
        applied.push(revision);
    }
    Ok(MigrationReport {
        from,
        to: current,
        applied,
    })
}

// ---------------------------------------------------------------------------
// inspector helpers (sqlalchemy Inspector equivalents)

async fn table_names(conn: &mut SqliteConnection) -> Result<HashSet<String>, sqlx::Error> {
    let names: Vec<String> =
        sqlx::query_scalar("SELECT name FROM sqlite_master WHERE type = 'table'")
            .fetch_all(&mut *conn)
            .await?;
    Ok(names.into_iter().collect())
}

async fn columns(conn: &mut SqliteConnection, table: &str) -> Result<HashSet<String>, sqlx::Error> {
    let names: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info(?)")
        .bind(table)
        .fetch_all(&mut *conn)
        .await?;
    Ok(names.into_iter().collect())
}

async fn index_names(
    conn: &mut SqliteConnection,
    table: &str,
) -> Result<HashSet<String>, sqlx::Error> {
    let names: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_index_list(?)")
        .bind(table)
        .fetch_all(&mut *conn)
        .await?;
    Ok(names.into_iter().collect())
}

async fn exec(conn: &mut SqliteConnection, sql: &str) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned()))
        .execute(&mut *conn)
        .await
        .map(|_| ())
}

/// SQLAlchemy's `CREATE TABLE` layout for SQLite.
fn create_table(name: &str, lines: &[&str]) -> String {
    format!("CREATE TABLE {name} (\n\t{}\n)", lines.join(", \n\t"))
}

fn create_index(name: &str, table: &str, column: &str, unique: bool) -> String {
    let unique = if unique { "UNIQUE " } else { "" };
    format!("CREATE {unique}INDEX {name} ON {table} ({column})")
}

fn add_column(table: &str, column_ddl: &str) -> String {
    format!("ALTER TABLE {table} ADD COLUMN {column_ddl}")
}

// ---------------------------------------------------------------------------
// revisions

async fn upgrade(
    conn: &mut SqliteConnection,
    revision: &str,
    clip_dim: usize,
) -> Result<(), sqlx::Error> {
    match revision {
        "92f7ecebc445" => initial(conn, clip_dim).await,
        "7b61f855d2b3" => add_missing_flags(conn).await,
        "4472c47816da" => exec(conn, "DROP TABLE IF EXISTS personsimilarity").await,
        "94d1f4d9ef32" => add_person_relationship(conn).await,
        "70b51c6758b2" => add_duplicateignore(conn).await,
        "71b51c6758b2" => remove_broken_status(conn).await,
        "c13f0d6d8e11" => add_person_media_link(conn).await,
        "a1b2c3d4e5f6" => add_laplacian_score(conn).await,
        "b2c3d4e5f6a7" => {
            add_column_if_missing(
                conn,
                "media",
                "processing_error",
                "processing_error VARCHAR",
            )
            .await
        }
        "d1e2f3a4b5c6" => add_column_if_missing(conn, "face", "timestamp", "timestamp FLOAT").await,
        "e5f6a7b8c9d0" => add_albums_events_places(conn).await,
        "f7a8b9c0d1e2" => {
            add_column_if_missing(conn, "face", "det_score", "det_score FLOAT").await?;
            add_column_if_missing(conn, "face", "frontality", "frontality FLOAT").await
        }
        "a3b4c5d6e7f8" => {
            if !index_names(conn, "face")
                .await?
                .contains("ix_face_media_id")
            {
                exec(
                    conn,
                    &create_index("ix_face_media_id", "face", "media_id", false),
                )
                .await?;
            }
            Ok(())
        }
        "b4c5d6e7f8a9" => {
            add_column_if_missing(
                conn,
                "event",
                "title_is_custom",
                "title_is_custom BOOLEAN DEFAULT 0 NOT NULL",
            )
            .await
        }
        "c5d6e7f8a9b0" => add_link_table_reverse_indexes(conn).await,
        "d6e7f8a9b0c1" => {
            let cols = columns(conn, "exifdata").await?;
            if !cols.contains("location_set_manually") {
                exec(
                    conn,
                    &add_column(
                        "exifdata",
                        "location_set_manually BOOLEAN DEFAULT 0 NOT NULL",
                    ),
                )
                .await?;
            }
            if !cols.contains("extracted") {
                exec(
                    conn,
                    &add_column("exifdata", "extracted BOOLEAN DEFAULT 1 NOT NULL"),
                )
                .await?;
            }
            Ok(())
        }
        "e8f9a0b1c2d3" => add_xmp_interop(conn).await,
        "f0a1b2c3d4e5" => add_tagging_feedback(conn).await,
        other => unreachable!("revision {other} is not in REVISIONS"),
    }
}

async fn add_column_if_missing(
    conn: &mut SqliteConnection,
    table: &str,
    column: &str,
    ddl: &str,
) -> Result<(), sqlx::Error> {
    if !columns(conn, table).await?.contains(column) {
        exec(conn, &add_column(table, ddl)).await?;
    }
    Ok(())
}

async fn initial(conn: &mut SqliteConnection, clip_dim: usize) -> Result<(), sqlx::Error> {
    let statements = [
        create_table(
            "blacklist",
            &[
                "id INTEGER NOT NULL",
                "path VARCHAR NOT NULL",
                "PRIMARY KEY (id)",
                "UNIQUE (path)",
            ],
        ),
        create_table(
            "duplicategroup",
            &[
                "id INTEGER NOT NULL",
                "created_at DATETIME NOT NULL",
                "PRIMARY KEY (id)",
            ],
        ),
        create_table(
            "face",
            &[
                "id INTEGER NOT NULL",
                "media_id INTEGER NOT NULL",
                "person_id INTEGER",
                "thumbnail_path VARCHAR",
                "bbox JSON",
                "embedding JSON",
                "PRIMARY KEY (id)",
                "FOREIGN KEY(media_id) REFERENCES media (id)",
                "FOREIGN KEY(person_id) REFERENCES person (id)",
            ],
        ),
        create_table(
            "media",
            &[
                "id INTEGER NOT NULL",
                "path VARCHAR NOT NULL",
                "filename VARCHAR NOT NULL",
                "thumbnail_path VARCHAR",
                "size INTEGER NOT NULL",
                "duration FLOAT",
                "width INTEGER",
                "height INTEGER",
                "views INTEGER NOT NULL",
                "inserted_at DATETIME NOT NULL",
                "created_at DATETIME NOT NULL",
                "faces_extracted BOOLEAN NOT NULL",
                "embeddings_created BOOLEAN NOT NULL",
                "ran_auto_tagging BOOLEAN NOT NULL",
                "extracted_scenes BOOLEAN NOT NULL",
                "is_favorite BOOLEAN NOT NULL",
                "phash VARCHAR",
                "PRIMARY KEY (id)",
                "UNIQUE (path)",
            ],
        ),
        create_index("ix_blacklist_path", "blacklist", "path", true),
        create_index("ix_media_created_at", "media", "created_at", false),
        create_index(
            "ix_media_embeddings_created",
            "media",
            "embeddings_created",
            false,
        ),
        create_index(
            "ix_media_faces_extracted",
            "media",
            "faces_extracted",
            false,
        ),
        create_index("ix_media_filename", "media", "filename", false),
        create_index("ix_media_inserted_at", "media", "inserted_at", false),
        create_index("ix_media_phash", "media", "phash", false),
        create_index("ix_media_views", "media", "views", false),
        create_table(
            "person",
            &[
                "id INTEGER NOT NULL",
                "name VARCHAR",
                "age INTEGER",
                "gender VARCHAR",
                "views INTEGER NOT NULL",
                "is_favorite BOOLEAN NOT NULL",
                "profile_face_id INTEGER",
                "appearance_count INTEGER NOT NULL",
                "PRIMARY KEY (id)",
                "FOREIGN KEY(profile_face_id) REFERENCES face (id)",
            ],
        ),
        // The initial migration's own vec0 statements (text differs from
        // ensure_vec_tables'; the media dimension is the CLIP setting now).
        format!(
            "
        CREATE VIRTUAL TABLE IF NOT EXISTS media_embeddings
        USING vec0(
            media_id    integer primary key,
            embedding   float[{clip_dim}]
        );
    "
        ),
        "
        CREATE VIRTUAL TABLE IF NOT EXISTS face_embeddings
        USING vec0(
            face_id     integer primary key,
            person_id   integer,
            embedding   float[512]
        );
    "
        .to_owned(),
        "
        CREATE VIRTUAL TABLE IF NOT EXISTS person_embeddings
        USING vec0(
            person_id   integer,
            embedding   float[512]
        );
    "
        .to_owned(),
        create_index(
            "ix_person_appearance_count",
            "person",
            "appearance_count",
            false,
        ),
        create_index(
            "ix_person_profile_face_id",
            "person",
            "profile_face_id",
            false,
        ),
        create_index("ix_person_views", "person", "views", false),
        create_table(
            "processingtask",
            &[
                "id VARCHAR NOT NULL",
                "task_type VARCHAR NOT NULL",
                "status VARCHAR NOT NULL",
                "total INTEGER NOT NULL",
                "processed INTEGER NOT NULL",
                "created_at DATETIME NOT NULL",
                "started_at DATETIME",
                "finished_at DATETIME",
                "PRIMARY KEY (id)",
            ],
        ),
        create_index(
            "ix_processingtask_status",
            "processingtask",
            "status",
            false,
        ),
        create_table(
            "tag",
            &[
                "id INTEGER NOT NULL",
                "name VARCHAR NOT NULL",
                "PRIMARY KEY (id)",
            ],
        ),
        create_index("ix_tag_name", "tag", "name", true),
        create_table(
            "duplicatemedia",
            &[
                "group_id INTEGER NOT NULL",
                "media_id INTEGER NOT NULL",
                "PRIMARY KEY (group_id, media_id)",
                "FOREIGN KEY(group_id) REFERENCES duplicategroup (id)",
                "FOREIGN KEY(media_id) REFERENCES media (id)",
            ],
        ),
        create_table(
            "exifdata",
            &[
                "id INTEGER NOT NULL",
                "media_id INTEGER NOT NULL",
                "make VARCHAR",
                "model VARCHAR",
                "timestamp DATETIME",
                "iso INTEGER",
                "exposure_time VARCHAR",
                "aperture VARCHAR",
                "focal_length FLOAT",
                "lat FLOAT",
                "lon FLOAT",
                "PRIMARY KEY (id)",
                "FOREIGN KEY(media_id) REFERENCES media (id)",
            ],
        ),
        create_index("ix_exifdata_iso", "exifdata", "iso", false),
        create_index("ix_exifdata_lat", "exifdata", "lat", false),
        create_index("ix_exifdata_lon", "exifdata", "lon", false),
        create_index("ix_exifdata_make", "exifdata", "make", false),
        create_index("ix_exifdata_media_id", "exifdata", "media_id", false),
        create_index("ix_exifdata_model", "exifdata", "model", false),
        create_index("ix_exifdata_timestamp", "exifdata", "timestamp", false),
        create_table(
            "mediataglink",
            &[
                "media_id INTEGER NOT NULL",
                "tag_id INTEGER NOT NULL",
                "auto_score FLOAT",
                "PRIMARY KEY (media_id, tag_id)",
                "FOREIGN KEY(media_id) REFERENCES media (id)",
                "FOREIGN KEY(tag_id) REFERENCES tag (id)",
            ],
        ),
        create_table(
            "personsimilarity",
            &[
                "person_id INTEGER NOT NULL",
                "other_id INTEGER NOT NULL",
                "similarity FLOAT NOT NULL",
                "calculated_at DATETIME NOT NULL",
                "PRIMARY KEY (person_id, other_id)",
                "FOREIGN KEY(other_id) REFERENCES person (id)",
                "FOREIGN KEY(person_id) REFERENCES person (id)",
            ],
        ),
        create_table(
            "persontaglink",
            &[
                "person_id INTEGER NOT NULL",
                "tag_id INTEGER NOT NULL",
                "PRIMARY KEY (person_id, tag_id)",
                "FOREIGN KEY(person_id) REFERENCES person (id)",
                "FOREIGN KEY(tag_id) REFERENCES tag (id)",
            ],
        ),
        create_table(
            "scene",
            &[
                "id INTEGER NOT NULL",
                "media_id INTEGER NOT NULL",
                "start_time FLOAT NOT NULL",
                "end_time FLOAT NOT NULL",
                "thumbnail_path VARCHAR",
                "description VARCHAR",
                "embedding JSON",
                "PRIMARY KEY (id)",
                "FOREIGN KEY(media_id) REFERENCES media (id)",
            ],
        ),
        create_index("ix_scene_embedding", "scene", "embedding", false),
        create_index("ix_scene_media_id", "scene", "media_id", false),
        create_table(
            "timelineevent",
            &[
                "id INTEGER NOT NULL",
                "title VARCHAR NOT NULL",
                "description VARCHAR",
                "event_date DATE NOT NULL",
                "recurrence VARCHAR",
                "person_id INTEGER NOT NULL",
                "PRIMARY KEY (id)",
                "FOREIGN KEY(person_id) REFERENCES person (id)",
            ],
        ),
        create_index("ix_timelineevent_title", "timelineevent", "title", false),
    ];
    for sql in &statements {
        exec(conn, sql).await?;
    }
    Ok(())
}

async fn add_missing_flags(conn: &mut SqliteConnection) -> Result<(), sqlx::Error> {
    let cols = columns(conn, "media").await?;
    let indexes = index_names(conn, "media").await?;
    if !cols.contains("missing_since") {
        exec(conn, &add_column("media", "missing_since DATETIME")).await?;
    }
    if !cols.contains("missing_confirmed") {
        exec(
            conn,
            &add_column("media", "missing_confirmed BOOLEAN DEFAULT 0 NOT NULL"),
        )
        .await?;
    }
    if !indexes.contains("ix_media_missing_since") {
        exec(
            conn,
            &create_index("ix_media_missing_since", "media", "missing_since", false),
        )
        .await?;
    }
    if !indexes.contains("ix_media_missing_confirmed") {
        exec(
            conn,
            &create_index(
                "ix_media_missing_confirmed",
                "media",
                "missing_confirmed",
                false,
            ),
        )
        .await?;
    }
    Ok(())
}

/// Python wraps the creation in `try/except OperationalError`: an existing
/// table skips the table **and** its index.
async fn add_person_relationship(conn: &mut SqliteConnection) -> Result<(), sqlx::Error> {
    if table_names(conn).await?.contains("person_relationship") {
        tracing::info!("Skipping creating of person_relationship as it already exists");
        return Ok(());
    }
    exec(
        conn,
        &create_table(
            "person_relationship",
            &[
                "person_a_id INTEGER NOT NULL",
                "person_b_id INTEGER NOT NULL",
                "coappearance_count INTEGER DEFAULT '0' NOT NULL",
                "last_media_id INTEGER",
                "updated_at DATETIME DEFAULT CURRENT_TIMESTAMP NOT NULL",
                "PRIMARY KEY (person_a_id, person_b_id)",
                "FOREIGN KEY(last_media_id) REFERENCES media (id)",
                "FOREIGN KEY(person_a_id) REFERENCES person (id) ON DELETE CASCADE",
                "FOREIGN KEY(person_b_id) REFERENCES person (id) ON DELETE CASCADE",
            ],
        ),
    )
    .await?;
    exec(
        conn,
        &create_index(
            "ix_person_relationship_coappearance_count",
            "person_relationship",
            "coappearance_count",
            false,
        ),
    )
    .await
}

async fn add_duplicateignore(conn: &mut SqliteConnection) -> Result<(), sqlx::Error> {
    if table_names(conn).await?.contains("duplicateignore") {
        tracing::info!("Table duplicateignore already exists!");
        return Ok(());
    }
    exec(
        conn,
        &create_table(
            "duplicateignore",
            &[
                "media_id_a INTEGER NOT NULL",
                "media_id_b INTEGER NOT NULL",
                "created_at DATETIME NOT NULL",
                "PRIMARY KEY (media_id_a, media_id_b)",
                "FOREIGN KEY(media_id_a) REFERENCES media (id)",
                "FOREIGN KEY(media_id_b) REFERENCES media (id)",
            ],
        ),
    )
    .await
}

async fn remove_broken_status(conn: &mut SqliteConnection) -> Result<(), sqlx::Error> {
    // Verbatim, including the double-quoted strings: SQLite reads them as string
    // literals because no such columns exist (the bundled build keeps SQLITE_DQS).
    exec(
        conn,
        r#"
        DELETE FROM processingtask WHERE status not in ("failed", "completed", "pending", "running", "cancelled")
    "#,
    )
    .await
}

async fn add_person_media_link(conn: &mut SqliteConnection) -> Result<(), sqlx::Error> {
    exec(
        conn,
        &create_table(
            "personmedialink",
            &[
                "person_id INTEGER NOT NULL",
                "media_id INTEGER NOT NULL",
                "created_at DATETIME NOT NULL",
                "PRIMARY KEY (person_id, media_id)",
                "FOREIGN KEY(person_id) REFERENCES person (id)",
                "FOREIGN KEY(media_id) REFERENCES media (id)",
            ],
        ),
    )
    .await?;
    exec(
        conn,
        &create_index(
            "ix_personmedialink_media_id",
            "personmedialink",
            "media_id",
            false,
        ),
    )
    .await
}

async fn add_laplacian_score(conn: &mut SqliteConnection) -> Result<(), sqlx::Error> {
    let cols = columns(conn, "media").await?;
    let indexes = index_names(conn, "media").await?;
    if !cols.contains("laplacian_score") {
        exec(conn, &add_column("media", "laplacian_score FLOAT")).await?;
    }
    if !indexes.contains("ix_media_laplacian_score") {
        exec(
            conn,
            &create_index(
                "ix_media_laplacian_score",
                "media",
                "laplacian_score",
                false,
            ),
        )
        .await?;
    }
    Ok(())
}

async fn add_albums_events_places(conn: &mut SqliteConnection) -> Result<(), sqlx::Error> {
    let tables = table_names(conn).await?;
    if !tables.contains("album") {
        exec(
            conn,
            &create_table(
                "album",
                &[
                    "id INTEGER NOT NULL",
                    "name VARCHAR NOT NULL",
                    "description VARCHAR",
                    "created_at DATETIME NOT NULL",
                    "cover_media_id INTEGER",
                    "PRIMARY KEY (id)",
                    "FOREIGN KEY(cover_media_id) REFERENCES media (id)",
                ],
            ),
        )
        .await?;
        exec(conn, &create_index("ix_album_name", "album", "name", false)).await?;
    }
    if !tables.contains("albummedialink") {
        exec(
            conn,
            &create_table(
                "albummedialink",
                &[
                    "album_id INTEGER NOT NULL",
                    "media_id INTEGER NOT NULL",
                    "created_at DATETIME NOT NULL",
                    "PRIMARY KEY (album_id, media_id)",
                    "FOREIGN KEY(album_id) REFERENCES album (id)",
                    "FOREIGN KEY(media_id) REFERENCES media (id)",
                ],
            ),
        )
        .await?;
    }
    if !tables.contains("event") {
        exec(
            conn,
            &create_table(
                "event",
                &[
                    "id INTEGER NOT NULL",
                    "title VARCHAR",
                    "start_at DATETIME NOT NULL",
                    "end_at DATETIME NOT NULL",
                    "media_count INTEGER NOT NULL",
                    "cover_media_id INTEGER",
                    "PRIMARY KEY (id)",
                    "FOREIGN KEY(cover_media_id) REFERENCES media (id)",
                ],
            ),
        )
        .await?;
        exec(
            conn,
            &create_index("ix_event_start_at", "event", "start_at", false),
        )
        .await?;
        exec(
            conn,
            &create_index("ix_event_end_at", "event", "end_at", false),
        )
        .await?;
    }
    if !tables.contains("eventmedialink") {
        exec(
            conn,
            &create_table(
                "eventmedialink",
                &[
                    "event_id INTEGER NOT NULL",
                    "media_id INTEGER NOT NULL",
                    "PRIMARY KEY (event_id, media_id)",
                    "FOREIGN KEY(event_id) REFERENCES event (id)",
                    "FOREIGN KEY(media_id) REFERENCES media (id)",
                ],
            ),
        )
        .await?;
    }
    if tables.contains("exifdata") {
        let cols = columns(conn, "exifdata").await?;
        if !cols.contains("city") {
            exec(conn, &add_column("exifdata", "city VARCHAR")).await?;
            exec(
                conn,
                &create_index("ix_exifdata_city", "exifdata", "city", false),
            )
            .await?;
        }
        if !cols.contains("country") {
            exec(conn, &add_column("exifdata", "country VARCHAR")).await?;
            exec(
                conn,
                &create_index("ix_exifdata_country", "exifdata", "country", false),
            )
            .await?;
        }
    }
    Ok(())
}

async fn add_link_table_reverse_indexes(conn: &mut SqliteConnection) -> Result<(), sqlx::Error> {
    const INDEXES: [(&str, &str); 8] = [
        ("mediataglink", "tag_id"),
        ("persontaglink", "tag_id"),
        ("albummedialink", "media_id"),
        ("eventmedialink", "media_id"),
        ("duplicatemedia", "media_id"),
        ("duplicateignore", "media_id_b"),
        ("person_relationship", "person_b_id"),
        ("personmedialink", "media_id"),
    ];
    let tables = table_names(conn).await?;
    for (table, column) in INDEXES {
        if !tables.contains(table) {
            continue;
        }
        let name = format!("ix_{table}_{column}");
        if !index_names(conn, table).await?.contains(&name) {
            exec(conn, &create_index(&name, table, column, false)).await?;
        }
    }
    Ok(())
}

async fn add_xmp_interop(conn: &mut SqliteConnection) -> Result<(), sqlx::Error> {
    let cols = columns(conn, "media").await?;
    for (name, ddl) in [
        ("rating", "rating INTEGER"),
        ("label", "label VARCHAR"),
        ("title", "title VARCHAR"),
        ("description", "description VARCHAR"),
        ("xmp_state", "xmp_state JSON"),
        ("derived_from_id", "derived_from_id INTEGER"),
    ] {
        if !cols.contains(name) {
            exec(conn, &add_column("media", ddl)).await?;
        }
    }
    if !index_names(conn, "media")
        .await?
        .contains("ix_media_derived_from_id")
    {
        exec(
            conn,
            &create_index(
                "ix_media_derived_from_id",
                "media",
                "derived_from_id",
                false,
            ),
        )
        .await?;
    }
    Ok(())
}

async fn add_tagging_feedback(conn: &mut SqliteConnection) -> Result<(), sqlx::Error> {
    let tables = table_names(conn).await?;
    add_column_if_missing(conn, "mediataglink", "auto_source", "auto_source VARCHAR").await?;
    if tables.contains("mediatagfeedback") {
        validate_tagging_table(
            conn,
            "mediatagfeedback",
            &["media_id", "tag_id", "accepted", "updated_at"],
            &["media_id", "tag_id"],
        )
        .await?;
    } else {
        exec(
            conn,
            &create_table(
                "mediatagfeedback",
                &[
                    "media_id INTEGER NOT NULL",
                    "tag_id INTEGER NOT NULL",
                    "accepted BOOLEAN NOT NULL",
                    "updated_at DATETIME NOT NULL",
                    "PRIMARY KEY (media_id, tag_id)",
                    "FOREIGN KEY(media_id) REFERENCES media (id)",
                    "FOREIGN KEY(tag_id) REFERENCES tag (id)",
                ],
            ),
        )
        .await?;
    }

    const INDEX: &str = "ix_mediatagfeedback_tag_id";
    let existing_index: Option<(bool, bool)> = sqlx::query_as(
        "SELECT [unique], partial FROM pragma_index_list('mediatagfeedback') WHERE name = ?",
    )
    .bind(INDEX)
    .fetch_optional(&mut *conn)
    .await?;
    if let Some((unique, partial)) = existing_index {
        let indexed: Vec<Option<String>> =
            sqlx::query_scalar("SELECT name FROM pragma_index_info(?) ORDER BY seqno")
                .bind(INDEX)
                .fetch_all(&mut *conn)
                .await?;
        if unique || partial || indexed != [Some("tag_id".to_owned())] {
            return Err(sqlx::Error::Protocol(format!(
                "existing index {INDEX} must be a non-unique index on mediatagfeedback.tag_id"
            )));
        }
    } else {
        exec(
            conn,
            &create_index(INDEX, "mediatagfeedback", "tag_id", false),
        )
        .await?;
    }

    if tables.contains("taggingfeature") {
        validate_tagging_table(
            conn,
            "taggingfeature",
            &[
                "media_id",
                "recipe",
                "source_mtime_ns",
                "source_size",
                "dimension",
                "vectors",
                "ram_model",
                "ram_scores",
            ],
            &["media_id"],
        )
        .await?;
    } else {
        exec(
            conn,
            &create_table(
                "taggingfeature",
                &[
                    "media_id INTEGER NOT NULL",
                    "recipe VARCHAR NOT NULL",
                    "source_mtime_ns BIGINT NOT NULL",
                    "source_size BIGINT NOT NULL",
                    "dimension INTEGER NOT NULL",
                    "vectors BLOB NOT NULL",
                    "ram_model VARCHAR",
                    "ram_scores JSON",
                    "PRIMARY KEY (media_id)",
                    "FOREIGN KEY(media_id) REFERENCES media (id)",
                ],
            ),
        )
        .await?;
    }

    exec(
        conn,
        "
        INSERT INTO mediatagfeedback (media_id,tag_id,accepted,updated_at)
        SELECT media_id,tag_id,1,CURRENT_TIMESTAMP FROM mediataglink WHERE auto_score IS NULL
        ON CONFLICT (media_id, tag_id) DO NOTHING
    ",
    )
    .await
}

async fn validate_tagging_table(
    conn: &mut SqliteConnection,
    table: &str,
    required_columns: &[&str],
    primary_key: &[&str],
) -> Result<(), sqlx::Error> {
    let existing = columns(conn, table).await?;
    if let Some(column) = required_columns
        .iter()
        .find(|name| !existing.contains(**name))
    {
        return Err(sqlx::Error::Protocol(format!(
            "existing table {table} is missing column {column}"
        )));
    }
    let key: Vec<String> =
        sqlx::query_scalar("SELECT name FROM pragma_table_info(?) WHERE pk > 0 ORDER BY pk")
            .bind(table)
            .fetch_all(conn)
            .await?;
    if key != primary_key {
        return Err(sqlx::Error::Protocol(format!(
            "existing table {table} must have primary key ({})",
            primary_key.join(", ")
        )));
    }
    Ok(())
}

/// Apply supported migrations before creating the runtime vector tables.
pub async fn prepare_database(pool: &SqlitePool, clip_dim: usize) -> Result<(), MigrationError> {
    let report = run_migrations(pool, clip_dim).await?;
    if !report.applied.is_empty() {
        tracing::info!("Database migrations applied successfully.");
    }
    crate::ensure_vec_tables(pool, clip_dim)
        .await
        .map_err(MigrationError::VectorTables)
}
