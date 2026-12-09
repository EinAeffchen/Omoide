//! `app/api/person/*`: persons, where they appear, merging, the
//! co-appearance graph and their timeline.

use sqlx::SqliteConnection;

use crate::error::{ApiError, ApiResult};
use crate::params::Checks;

pub mod appearances;
pub mod core;
pub mod merging;
pub mod relationships;
pub mod timeline;

pub(crate) fn person_not_found() -> ApiError {
    ApiError::not_found("Person not found")
}

/// The `person_id` path parameter alone.
pub(crate) fn person_path_id(raw: &str) -> ApiResult<i64> {
    let mut checks = Checks::new();
    let id = checks.path_int("person_id", raw);
    checks.finish()?;
    Ok(id.unwrap_or_default())
}

/// `session.get(Person, id) is not None`.
pub(crate) async fn person_exists(c: &mut SqliteConnection, person_id: i64) -> sqlx::Result<bool> {
    let id: Option<i64> = sqlx::query_scalar("SELECT person.id FROM person WHERE person.id = ?")
        .bind(person_id)
        .fetch_optional(c)
        .await?;
    Ok(id.is_some())
}

/// `(faces, media links)` of the person's media, as the count and timeline
/// queries select them.
pub(crate) const PERSON_MEDIA_IDS: &str = "SELECT face.media_id AS media_id FROM face \
     WHERE face.person_id = ?1 UNION ALL SELECT personmedialink.media_id AS media_id \
     FROM personmedialink WHERE personmedialink.person_id = ?1";
