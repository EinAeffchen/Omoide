//! Naive datetimes spelled like Python's `datetime.isoformat()`.
//!
//! The database stores naive (wall-clock) datetimes and pydantic serializes
//! them as `2026-10-14T13:48:04.451852`, or `2026-09-06T20:24:28` when the
//! microseconds are zero. chrono's own serde form differs (it prints `.450`
//! for 450 ms), so the API uses this newtype.

use chrono::{DateTime, NaiveDate, NaiveDateTime, Timelike};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::str::FromStr;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PyDateTime(pub NaiveDateTime);

impl PyDateTime {
    /// Truncates to microseconds, Python's resolution.
    pub fn new(dt: NaiveDateTime) -> PyDateTime {
        let micros = dt.nanosecond() / 1_000 * 1_000;
        PyDateTime(dt.with_nanosecond(micros).unwrap_or(dt))
    }
}

impl From<NaiveDateTime> for PyDateTime {
    fn from(dt: NaiveDateTime) -> PyDateTime {
        PyDateTime::new(dt)
    }
}

impl fmt::Display for PyDateTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0.format("%Y-%m-%dT%H:%M:%S"))?;
        let micros = self.0.nanosecond() / 1_000;
        if micros != 0 {
            write!(f, ".{micros:06}")?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError(String);

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid datetime: {:?}", self.0)
    }
}

impl std::error::Error for ParseError {}

impl FromStr for PyDateTime {
    type Err = ParseError;

    /// What pydantic accepts in a JSON string: `YYYY-MM-DD[T| ]HH:MM[:SS[.f]]`
    /// with an optional `Z`/`±HH:MM` offset, or a bare date (midnight). An
    /// offset is dropped, keeping the wall-clock time: that is what
    /// SQLAlchemy stores for a tz-aware value in SQLite (PLAN.md §16 F37).
    fn from_str(s: &str) -> Result<PyDateTime, ParseError> {
        let t = s.trim();
        for fmt in [
            "%Y-%m-%dT%H:%M:%S%.f",
            "%Y-%m-%d %H:%M:%S%.f",
            "%Y-%m-%dT%H:%M",
            "%Y-%m-%d %H:%M",
        ] {
            if let Ok(dt) = NaiveDateTime::parse_from_str(t, fmt) {
                return Ok(PyDateTime::new(dt));
            }
        }
        let rfc = if t.len() > 10 && t.as_bytes()[10] == b' ' {
            format!("{}T{}", &t[..10], &t[11..])
        } else {
            t.to_owned()
        };
        if let Ok(dt) = DateTime::parse_from_rfc3339(&rfc.replace('z', "Z")) {
            return Ok(PyDateTime::new(dt.naive_local()));
        }
        if let Ok(d) = NaiveDate::parse_from_str(t, "%Y-%m-%d") {
            return Ok(PyDateTime(d.and_hms_opt(0, 0, 0).unwrap_or_default()));
        }
        Err(ParseError(s.to_owned()))
    }
}

impl Serialize for PyDateTime {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for PyDateTime {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<PyDateTime, D::Error> {
        let s = std::borrow::Cow::<str>::deserialize(deserializer)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_isoformat() {
        for s in [
            "2026-10-14T13:48:04.451852",
            "2026-09-06T20:24:28",
            "2026-09-06T20:24:28.450000",
            "2026-09-06T20:24:28.000001",
        ] {
            assert_eq!(s.parse::<PyDateTime>().unwrap().to_string(), s);
        }
    }

    #[test]
    fn lenient_input() {
        let cases = [
            ("2026-09-06 20:24:28", "2026-09-06T20:24:28"),
            ("2026-09-06T20:24", "2026-09-06T20:24:00"),
            ("2026-09-06T20:24:28Z", "2026-09-06T20:24:28"),
            ("2026-09-06T20:24:28.5+02:00", "2026-09-06T20:24:28.500000"),
            ("2026-09-06", "2026-09-06T00:00:00"),
            (
                "2026-09-06T20:24:28.123456789",
                "2026-09-06T20:24:28.123456",
            ),
        ];
        for (input, want) in cases {
            assert_eq!(
                input.parse::<PyDateTime>().unwrap().to_string(),
                want,
                "{input}"
            );
        }
        assert!("yesterday".parse::<PyDateTime>().is_err());
    }
}
