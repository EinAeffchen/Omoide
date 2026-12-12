//! Repositories (PLAN.md §6.4): hand-written SQL per aggregate, as async
//! functions over one connection, so a caller decides about transactions.
//!
//! Values are written the way SQLAlchemy writes them, so rows look the same
//! whichever app wrote them: datetimes as `YYYY-MM-DD HH:MM:SS.ffffff`
//! (naive; an aware value is stored as its wall-clock time), booleans as
//! 0/1, JSON as compact `json.dumps` text.

pub mod clustering;
pub mod duplicates;
pub mod embeddings;
pub mod events;
pub mod exif;
pub mod faces;
pub mod media;
pub mod persons;
pub mod processor_runs;
pub mod scan;
pub mod scenes;
pub mod tagging;
pub mod tasks;
pub mod xmp;

use chrono::{NaiveDateTime, Utc};

/// SQLAlchemy's SQLite `DateTime` storage format.
pub fn sa_datetime(dt: NaiveDateTime) -> String {
    dt.format("%Y-%m-%d %H:%M:%S%.6f").to_string()
}

/// `datetime.now(timezone.utc)` as SQLAlchemy stores it (UTC wall clock).
///
/// Every record timestamp (when the app created, inserted, updated or
/// finished something) is written in UTC, also where Python wrote the
/// local wall clock (F136); the frontend shows them in local time. Capture
/// times (`exifdata.timestamp`, `media.created_at`) stay naive wall-clock
/// dates, as EXIF has no time zone.
pub fn utc_now() -> String {
    sa_datetime(Utc::now().naive_utc())
}

/// Parses a stored datetime (SQLAlchemy writes microseconds; older rows or
/// other writers may not).
pub fn parse_sa_datetime(text: &str) -> Option<NaiveDateTime> {
    [
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S%.f",
    ]
    .iter()
    .find_map(|f| NaiveDateTime::parse_from_str(text, f).ok())
}

/// `?, ?, …` for `n` bind parameters.
pub(crate) fn placeholders(n: usize) -> String {
    vec!["?"; n].join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn datetime_round_trip() {
        let dt = NaiveDateTime::parse_from_str("2026-12-07 16:11:43", "%Y-%m-%d %H:%M:%S").unwrap();
        assert_eq!(sa_datetime(dt), "2026-12-07 16:11:43.000000");
        assert_eq!(parse_sa_datetime("2026-12-07 16:11:43.000000"), Some(dt));
        assert_eq!(parse_sa_datetime("2026-12-07 16:11:43"), Some(dt));
    }
}
