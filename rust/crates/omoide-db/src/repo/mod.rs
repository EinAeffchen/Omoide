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
pub fn utc_now() -> String {
    sa_datetime(Utc::now().naive_utc())
}

/// `datetime.now()` (local wall clock) as SQLAlchemy stores it.
pub fn local_now() -> String {
    sa_datetime(chrono::Local::now().naive_local())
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
