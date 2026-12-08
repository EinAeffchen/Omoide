//! Python's text forms of values: `json.dumps` (ASCII, compact or default
//! separators) and pydantic's datetime serialization.

use omoide_db::repo::parse_sa_datetime;
use serde_json::Value;

/// A JSON string literal as `json.dumps` writes it (`ensure_ascii`).
pub fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if !(' '..='~').contains(&c) => {
                let mut buf = [0u16; 2];
                for unit in c.encode_utf16(&mut buf) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `json.dumps(value, separators=(",", ":"))` (ASCII; floats through
/// serde_json, which matches `repr` for the values the API encodes).
pub fn dumps_compact(value: &Value) -> String {
    match value {
        Value::Null => "null".into(),
        Value::Bool(b) => if *b { "true" } else { "false" }.into(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => quote(s),
        Value::Array(items) => {
            let parts: Vec<String> = items.iter().map(dumps_compact).collect();
            format!("[{}]", parts.join(","))
        }
        Value::Object(map) => {
            let parts: Vec<String> = map
                .iter()
                .map(|(k, v)| format!("{}:{}", quote(k), dumps_compact(v)))
                .collect();
            format!("{{{}}}", parts.join(","))
        }
    }
}

/// A stored naive datetime as pydantic (and `datetime.isoformat`) writes
/// it: `YYYY-MM-DDTHH:MM:SS`, plus `.ffffff` when there are microseconds.
/// Text that doesn't parse is passed through.
pub fn py_dt(stored: &str) -> String {
    match parse_sa_datetime(stored) {
        Some(dt) => {
            if dt.and_utc().timestamp_subsec_micros() == 0 {
                dt.format("%Y-%m-%dT%H:%M:%S").to_string()
            } else {
                dt.format("%Y-%m-%dT%H:%M:%S%.6f").to_string()
            }
        }
        None => stored.to_string(),
    }
}

/// A record timestamp (stored as the UTC wall clock, F136) marked as UTC
/// for the API: [`py_dt`] plus `Z` (PLAN §13 Q6), so browsers convert it to
/// local time.
pub fn utc_dt(stored: &str) -> String {
    let mut s = py_dt(stored);
    s.push('Z');
    s
}

pub fn opt_py_dt(stored: Option<&str>) -> Option<String> {
    stored.map(py_dt)
}

pub fn opt_utc_dt(stored: Option<&str>) -> Option<String> {
    stored.map(utc_dt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn datetimes_like_pydantic() {
        assert_eq!(py_dt("2026-07-12 17:23:59.000000"), "2026-07-12T17:23:59");
        assert_eq!(
            py_dt("2026-09-11 09:36:41.651821"),
            "2026-09-11T09:36:41.651821"
        );
        assert_eq!(
            py_dt("2026-01-02 03:04:05.500000"),
            "2026-01-02T03:04:05.500000"
        );
        assert_eq!(py_dt("2026-07-12 17:23:59"), "2026-07-12T17:23:59");
        assert_eq!(
            utc_dt("2026-07-12 17:23:59.000001"),
            "2026-07-12T17:23:59.000001Z"
        );
        assert_eq!(py_dt("garbage"), "garbage");
    }

    #[test]
    fn dumps_like_python() {
        let v =
            json!(["newest", {"$dt": "2026-03-14T14:43:26"}, 1655, "\u{fc}\u{8}\"", null, true]);
        // `\\u00fc` etc.: the escapes json.dumps writes (ASCII output)
        let want =
            "[\"newest\",{\"$dt\":\"2026-03-14T14:43:26\"},1655,\"\\u00fc\\b\\\"\",null,true]";
        assert_eq!(dumps_compact(&v), want);
        assert_eq!(quote("\u{1f600}\u{7f}"), "\"\\ud83d\\ude00\\u007f\"");
    }
}
