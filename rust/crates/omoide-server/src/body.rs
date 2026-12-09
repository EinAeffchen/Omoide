//! JSON request bodies validated like a FastAPI body model (pydantic, lax
//! mode), with pydantic's error entries; probed on FastAPI (P4-3).
//!
//! FastAPI parses the body as JSON only for an `application/json` (or
//! `+json`) content type; anything else stays bytes and fails the model
//! with `model_attributes_type`. An empty body is `missing`. Invalid JSON is
//! reported alone (`json_invalid`), before any other parameter is checked.

use axum::http::{HeaderMap, StatusCode, header};
use serde_json::{Map, Value};

use crate::error::{ApiError, ApiResult, ValidationItem};
use crate::params::{Checks, py_bool, py_float};

/// A parsed request body, before the model's fields are read.
pub struct Body {
    /// The JSON object, when the body is one.
    object: Option<Map<String, Value>>,
    /// `Body(..., embed=True)` parameters (or several `Body` parameters):
    /// a missing field's error has `input: null`.
    embedded: bool,
    /// An embedded body that is not an object: FastAPI reports every
    /// field missing, optional ones included.
    all_missing: bool,
}

/// The body as FastAPI reads it before validation.
enum Raw {
    Json(Value),
    /// Not a JSON content type: the bytes as text.
    Text(String),
}

fn is_json_content_type(value: &str) -> bool {
    let mime = value
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match mime.split_once('/') {
        Some(("application", subtype)) => subtype == "json" || subtype.ends_with("+json"),
        _ => false,
    }
}

/// Python's `json.JSONDecodeError` message and character position for a
/// serde_json syntax error (approximate: F144).
fn json_error(text: &str, e: &serde_json::Error) -> (String, usize) {
    let msg = e.to_string();
    let reason = if msg.contains("EOF while parsing") {
        "Expecting value"
    } else if msg.contains("trailing characters") {
        "Extra data"
    } else if msg.contains("key must be a string") {
        "Expecting property name enclosed in double quotes"
    } else if msg.contains("expected `:`") {
        "Expecting ':' delimiter"
    } else if msg.contains("expected `,`") {
        "Expecting ',' delimiter"
    } else if msg.contains("control character") {
        "Invalid control character at"
    } else {
        "Expecting value"
    };
    // serde_json: 1-based line and column of the offending character.
    let mut pos = 0;
    for (i, line) in text.split('\n').enumerate() {
        if i + 1 == e.line() {
            pos += e.column().saturating_sub(1).min(line.chars().count());
            break;
        }
        pos += line.chars().count() + 1;
    }
    (reason.to_string(), pos)
}

impl Body {
    /// Reads the body like FastAPI before validation. `checks` gets the
    /// model-level error (missing body, not an object); invalid JSON ends
    /// the request at once.
    pub fn parse(headers: &HeaderMap, bytes: &[u8], checks: &mut Checks) -> ApiResult<Body> {
        if bytes.is_empty() {
            checks.push(ValidationItem::missing(crate::loc!["body"]));
            return Ok(Body::failed());
        }
        let value = match Self::read(headers, bytes)? {
            Raw::Json(v) => v,
            Raw::Text(t) => Value::from(t),
        };
        match value {
            Value::Object(object) => Ok(Body {
                object: Some(object),
                embedded: false,
                all_missing: false,
            }),
            other => {
                checks.push(ValidationItem::new(
                    "model_attributes_type",
                    crate::loc!["body"],
                    "Input should be a valid dictionary or object to extract fields from",
                    other,
                ));
                Ok(Body::failed())
            }
        }
    }

    /// Reads a body of embedded parameters (`Body(..., embed=True)`, or
    /// several `Body` parameters), probed on FastAPI: an empty body has no
    /// fields (so only required ones are missing), a body that is not a
    /// JSON object has every field missing; missing fields report
    /// `input: null`. Invalid JSON ends the request like [`Body::parse`].
    pub fn parse_embedded(headers: &HeaderMap, bytes: &[u8]) -> ApiResult<Body> {
        let object = if bytes.is_empty() {
            Some(Map::new())
        } else {
            match Self::read(headers, bytes)? {
                Raw::Json(Value::Object(object)) => Some(object),
                _ => None,
            }
        };
        Ok(Body {
            all_missing: object.is_none(),
            object: Some(object.unwrap_or_default()),
            embedded: true,
        })
    }

    fn failed() -> Body {
        Body {
            object: None,
            embedded: false,
            all_missing: false,
        }
    }

    /// The body as JSON for a JSON content type, else as text.
    fn read(headers: &HeaderMap, bytes: &[u8]) -> ApiResult<Raw> {
        let content_type = headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        Ok(
            if !content_type.is_empty() && is_json_content_type(content_type) {
                let Ok(text) = std::str::from_utf8(bytes) else {
                    return Err(ApiError::new(
                        StatusCode::BAD_REQUEST,
                        "There was an error parsing the body",
                    ));
                };
                match serde_json::from_str::<Value>(text) {
                    Ok(v) => Raw::Json(v),
                    Err(e) => {
                        let (reason, pos) = json_error(text, &e);
                        let mut ctx = Map::new();
                        ctx.insert("error".into(), Value::from(reason));
                        return Err(ApiError::Validation(vec![
                            ValidationItem::new(
                                "json_invalid",
                                crate::loc!["body", pos],
                                "JSON decode error",
                                Value::Object(Map::new()),
                            )
                            .with_ctx(ctx),
                        ]));
                    }
                }
            } else {
                Raw::Text(String::from_utf8_lossy(bytes).into_owned())
            },
        )
    }

    /// The JSON object, when the body is one.
    pub fn object(&self) -> Option<&Map<String, Value>> {
        self.object.as_ref()
    }

    /// Whether the body sets the field (pydantic's `exclude_unset`).
    pub fn has(&self, name: &str) -> bool {
        !self.all_missing && self.object.as_ref().is_some_and(|o| o.contains_key(name))
    }

    /// The field's value: `Err(())` when the body failed already or the
    /// required field is missing (reported), `Ok(None)` for an absent
    /// optional field.
    fn field<'a>(
        &'a self,
        checks: &mut Checks,
        name: &str,
        required: bool,
    ) -> Result<Option<&'a Value>, ()> {
        let Some(object) = &self.object else {
            return Err(());
        };
        if self.all_missing {
            checks.push(ValidationItem::missing(crate::loc!["body", name]));
            return Err(());
        }
        match object.get(name) {
            Some(v) => Ok(Some(v)),
            None if required => {
                checks.push(ValidationItem::new(
                    "missing",
                    crate::loc!["body", name],
                    "Field required",
                    if self.embedded {
                        Value::Null
                    } else {
                        Value::Object(object.clone())
                    },
                ));
                Err(())
            }
            None => Ok(None),
        }
    }

    /// pydantic's lax (python mode) int: ints, integral floats, bools and
    /// int strings.
    fn int_value(checks: &mut Checks, loc: Vec<Value>, v: &Value) -> Option<i64> {
        let parsed = match v {
            Value::Number(n) => match n.as_i64() {
                Some(i) => Ok(i),
                None => match n.as_f64() {
                    Some(f) if f.is_finite() && f.fract() == 0.0 => Ok(f as i64),
                    _ => Err((
                        "int_from_float",
                        "Input should be a valid integer, got a number with a fractional part",
                    )),
                },
            },
            Value::Bool(b) => Ok(i64::from(*b)),
            Value::String(s) => crate::params::py_int(s).ok_or((
                "int_parsing",
                "Input should be a valid integer, unable to parse string as an integer",
            )),
            _ => Err(("int_type", "Input should be a valid integer")),
        };
        match parsed {
            Ok(i) => Some(i),
            Err((kind, msg)) => {
                checks.push(ValidationItem::new(kind, loc, msg, v.clone()));
                None
            }
        }
    }

    /// A required `int` field.
    pub fn int(&self, checks: &mut Checks, name: &str) -> Option<i64> {
        let v = self.field(checks, name, true).ok()??;
        Self::int_value(checks, crate::loc!["body", name], v)
    }

    /// An `int | None = None` field: `Some(None)` when absent or null.
    pub fn opt_int(&self, checks: &mut Checks, name: &str) -> Option<Option<i64>> {
        match self.field(checks, name, false).ok()? {
            None | Some(Value::Null) => Some(None),
            Some(v) => Self::int_value(checks, crate::loc!["body", name], v).map(Some),
        }
    }

    /// A required `list[int]` field (each bad item reported at its index).
    pub fn int_list(&self, checks: &mut Checks, name: &str) -> Option<Vec<i64>> {
        let v = self.field(checks, name, true).ok()??;
        let Value::Array(items) = v else {
            checks.push(ValidationItem::new(
                "list_type",
                crate::loc!["body", name],
                "Input should be a valid list",
                v.clone(),
            ));
            return None;
        };
        let mut out = Some(Vec::with_capacity(items.len()));
        for (i, item) in items.iter().enumerate() {
            match Self::int_value(checks, crate::loc!["body", name, i], item) {
                Some(n) => {
                    if let Some(list) = out.as_mut() {
                        list.push(n);
                    }
                }
                None => out = None,
            }
        }
        out
    }

    /// A `list[int] = []` field.
    pub fn int_list_or_empty(&self, checks: &mut Checks, name: &str) -> Option<Vec<i64>> {
        if self.object.is_some() && !self.has(name) {
            return Some(Vec::new());
        }
        self.int_list(checks, name)
    }

    /// A `bool = default` field.
    pub fn bool_or(&self, checks: &mut Checks, name: &str, default: bool) -> Option<bool> {
        if self.object.is_some() && !self.has(name) {
            return Some(default);
        }
        self.bool(checks, name)
    }

    /// A `float = default` field.
    pub fn float_or(&self, checks: &mut Checks, name: &str, default: f64) -> Option<f64> {
        if self.object.is_some() && !self.has(name) {
            return Some(default);
        }
        self.float(checks, name)
    }

    /// An `int = default` field.
    pub fn int_or(&self, checks: &mut Checks, name: &str, default: i64) -> Option<i64> {
        if self.object.is_some() && !self.has(name) {
            return Some(default);
        }
        self.int(checks, name)
    }

    /// A `str = default` field.
    pub fn str_or(&self, checks: &mut Checks, name: &str, default: &str) -> Option<String> {
        if self.object.is_some() && !self.has(name) {
            return Some(default.to_string());
        }
        self.str(checks, name)
    }

    /// pydantic's `min_length`/`max_length` on a parsed `str` field
    /// (lengths in code points); `None` when it fails (reported).
    pub fn check_len(
        checks: &mut Checks,
        name: &str,
        value: String,
        min: Option<usize>,
        max: Option<usize>,
    ) -> Option<String> {
        let len = value.chars().count();
        let plural = |n: usize| if n == 1 { "" } else { "s" };
        let failed = if let Some(min) = min.filter(|m| len < *m) {
            Some((
                "string_too_short",
                format!("String should have at least {min} character{}", plural(min)),
                "min_length",
                min,
            ))
        } else {
            max.filter(|m| len > *m).map(|max| {
                (
                    "string_too_long",
                    format!("String should have at most {max} character{}", plural(max)),
                    "max_length",
                    max,
                )
            })
        };
        let Some((kind, msg, key, bound)) = failed else {
            return Some(value);
        };
        let mut ctx = serde_json::Map::new();
        ctx.insert(key.into(), Value::from(bound));
        checks.push(
            ValidationItem::new(kind, crate::loc!["body", name], msg, Value::from(value))
                .with_ctx(ctx),
        );
        None
    }

    /// A required `list[str]` field (each bad item reported at its index).
    pub fn str_list(&self, checks: &mut Checks, name: &str) -> Option<Vec<String>> {
        let v = self.field(checks, name, true).ok()??;
        let Value::Array(items) = v else {
            checks.push(ValidationItem::new(
                "list_type",
                crate::loc!["body", name],
                "Input should be a valid list",
                v.clone(),
            ));
            return None;
        };
        let mut out = Some(Vec::with_capacity(items.len()));
        for (i, item) in items.iter().enumerate() {
            match item {
                Value::String(s) => {
                    if let Some(list) = out.as_mut() {
                        list.push(s.clone());
                    }
                }
                other => {
                    checks.push(ValidationItem::new(
                        "string_type",
                        crate::loc!["body", name, i],
                        "Input should be a valid string",
                        other.clone(),
                    ));
                    out = None;
                }
            }
        }
        out
    }

    /// A required `str` field.
    pub fn str(&self, checks: &mut Checks, name: &str) -> Option<String> {
        let v = self.field(checks, name, true).ok()??;
        if let Value::String(s) = v {
            return Some(s.clone());
        }
        checks.push(ValidationItem::new(
            "string_type",
            crate::loc!["body", name],
            "Input should be a valid string",
            v.clone(),
        ));
        None
    }

    /// A required `date` field, as `YYYY-MM-DD`.
    pub fn date(&self, checks: &mut Checks, name: &str) -> Option<String> {
        let v = self.field(checks, name, true).ok()??;
        date_value(checks, name, v)
    }

    /// A `date | None = None` field.
    pub fn opt_date(&self, checks: &mut Checks, name: &str) -> Option<Option<String>> {
        match self.field(checks, name, false).ok()? {
            None | Some(Value::Null) => Some(None),
            Some(v) => date_value(checks, name, v).map(Some),
        }
    }

    fn float_value(checks: &mut Checks, name: &str, v: &Value) -> Option<f64> {
        let parsed = match v {
            Value::Number(n) => n.as_f64(),
            Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
            Value::String(s) => {
                let f = py_float(s);
                if f.is_none() {
                    checks.push(ValidationItem::new(
                        "float_parsing",
                        crate::loc!["body", name],
                        "Input should be a valid number, unable to parse string as a number",
                        v.clone(),
                    ));
                }
                return f;
            }
            _ => None,
        };
        if parsed.is_none() {
            checks.push(ValidationItem::new(
                "float_type",
                crate::loc!["body", name],
                "Input should be a valid number",
                v.clone(),
            ));
        }
        parsed
    }

    /// A required `float` field.
    pub fn float(&self, checks: &mut Checks, name: &str) -> Option<f64> {
        let v = self.field(checks, name, true).ok()??;
        Self::float_value(checks, name, v)
    }

    /// A `float | None = None` field: `Some(None)` when absent or null.
    pub fn opt_float(&self, checks: &mut Checks, name: &str) -> Option<Option<f64>> {
        match self.field(checks, name, false).ok()? {
            None | Some(Value::Null) => Some(None),
            Some(v) => Self::float_value(checks, name, v).map(Some),
        }
    }

    /// A required `bool` field.
    pub fn bool(&self, checks: &mut Checks, name: &str) -> Option<bool> {
        let v = self.field(checks, name, true).ok()??;
        let parsed = match v {
            Value::Bool(b) => Some(*b),
            Value::Number(n) => match n.as_f64() {
                Some(0.0) => Some(false),
                Some(1.0) => Some(true),
                _ => None,
            },
            Value::String(s) => py_bool(s),
            _ => {
                checks.push(ValidationItem::new(
                    "bool_type",
                    crate::loc!["body", name],
                    "Input should be a valid boolean",
                    v.clone(),
                ));
                return None;
            }
        };
        if parsed.is_none() {
            checks.push(ValidationItem::new(
                "bool_parsing",
                crate::loc!["body", name],
                "Input should be a valid boolean, unable to interpret input",
                v.clone(),
            ));
        }
        parsed
    }

    /// A `str | None = None` field.
    pub fn opt_str(&self, checks: &mut Checks, name: &str) -> Option<Option<String>> {
        match self.field(checks, name, false).ok()? {
            None | Some(Value::Null) => Some(None),
            Some(Value::String(s)) => Some(Some(s.clone())),
            Some(v) => {
                checks.push(ValidationItem::new(
                    "string_type",
                    crate::loc!["body", name],
                    "Input should be a valid string",
                    v.clone(),
                ));
                None
            }
        }
    }

    /// A required `Literal[...]` field of strings.
    pub fn literal(&self, checks: &mut Checks, name: &str, allowed: &[&str]) -> Option<String> {
        let v = self.field(checks, name, true).ok()??;
        if let Value::String(s) = v
            && allowed.contains(&s.as_str())
        {
            return Some(s.clone());
        }
        checks.push(crate::params::literal_error(
            crate::loc!["body", name],
            allowed,
            v.clone(),
        ));
        None
    }
}

/// The error speedate gives for a date string that does not parse
/// (`date_from_datetime_parsing`'s `ctx.error`; the common cases).
fn date_parse_error(s: &str) -> &'static str {
    let b = s.as_bytes();
    let digits = |r: std::ops::Range<usize>| b[r].iter().all(u8::is_ascii_digit);
    if b.len() < 10 {
        "input is too short"
    } else if !digits(0..4) {
        "invalid character in year"
    } else if b[4] != b'-' || b[7] != b'-' {
        "invalid date separator"
    } else if !digits(5..7) {
        "invalid character in month"
    } else if !digits(8..10) {
        "invalid character in day"
    } else if !(1..=12).contains(&s[5..7].parse::<u32>().unwrap_or(0)) {
        "month value is outside expected range"
    } else if chrono::NaiveDate::parse_from_str(&s[..10], "%Y-%m-%d").is_err() {
        "day value is outside expected range"
    } else {
        "invalid datetime separator, expected `T`, `t`, `_` or space"
    }
}

/// pydantic's lax (python mode) `date`: `YYYY-MM-DD`, a datetime string or
/// unix timestamp (seconds, or milliseconds above 2e10) at exactly
/// midnight. Error texts follow speedate for the common cases (F155).
fn date_value(checks: &mut Checks, name: &str, v: &Value) -> Option<String> {
    use chrono::{DateTime, NaiveDate, NaiveDateTime, Timelike};
    let loc = || crate::loc!["body", name];
    let inexact = |checks: &mut Checks| {
        checks.push(ValidationItem::new(
            "date_from_datetime_inexact",
            loc(),
            "Datetimes provided to dates should have zero time - e.g. be exact dates",
            v.clone(),
        ));
        None
    };
    let from_timestamp = |checks: &mut Checks, ts: f64| {
        let secs = if ts.abs() > 2e10 { ts / 1000.0 } else { ts };
        if secs.fract() != 0.0 || secs.rem_euclid(86_400.0) != 0.0 {
            return inexact(checks);
        }
        DateTime::from_timestamp(secs as i64, 0).map(|d| d.date_naive().to_string())
    };
    match v {
        Value::Number(n) => from_timestamp(checks, n.as_f64().unwrap_or(f64::NAN)),
        Value::String(s) => {
            if !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()) {
                return from_timestamp(checks, s.parse::<f64>().unwrap_or(f64::NAN));
            }
            if s.len() == 10
                && let Ok(d) = NaiveDate::parse_from_str(s, "%Y-%m-%d")
            {
                return Some(d.to_string());
            }
            let text = s.trim_end_matches(['Z', 'z']);
            let text = match text.rfind(['+', '-']).filter(|&i| i > 10) {
                Some(i) => &text[..i],
                None => text,
            };
            let datetime = text.get(10..11).and_then(|sep| {
                matches!(sep, "T" | "t" | "_" | " ")
                    .then(|| format!("{}T{}", &text[..10], &text[11..]))
                    .and_then(|t| {
                        [
                            "%Y-%m-%dT%H:%M:%S%.f",
                            "%Y-%m-%dT%H:%M:%S",
                            "%Y-%m-%dT%H:%M",
                        ]
                        .iter()
                        .find_map(|f| NaiveDateTime::parse_from_str(&t, f).ok())
                    })
            });
            match datetime {
                Some(dt) if dt.num_seconds_from_midnight() == 0 && dt.nanosecond() == 0 => {
                    Some(dt.date().to_string())
                }
                Some(_) => inexact(checks),
                None => {
                    let error = date_parse_error(s);
                    let mut ctx = Map::new();
                    ctx.insert("error".into(), Value::from(error));
                    checks.push(
                        ValidationItem::new(
                            "date_from_datetime_parsing",
                            loc(),
                            format!("Input should be a valid date or datetime, {error}"),
                            v.clone(),
                        )
                        .with_ctx(ctx),
                    );
                    None
                }
            }
        }
        _ => {
            checks.push(ValidationItem::new(
                "date_type",
                loc(),
                "Input should be a valid date",
                v.clone(),
            ));
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn json_headers() -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        h
    }

    fn kinds(checks: Checks) -> Vec<&'static str> {
        match checks.finish() {
            Ok(()) => Vec::new(),
            Err(ApiError::Validation(items)) => items.iter().map(|i| i.kind).collect(),
            Err(e) => panic!("{e:?}"),
        }
    }

    #[test]
    fn body_errors_like_fastapi() {
        // missing body, non-JSON content type, not an object
        let mut c = Checks::new();
        let b = Body::parse(&json_headers(), b"", &mut c).unwrap();
        assert_eq!(b.float(&mut c, "latitude"), None);
        assert_eq!(kinds(c), ["missing"]);
        let mut c = Checks::new();
        Body::parse(&HeaderMap::new(), br#"{"a":1}"#, &mut c).unwrap();
        assert_eq!(kinds(c), ["model_attributes_type"]);
        let mut c = Checks::new();
        Body::parse(&json_headers(), b"[1]", &mut c).unwrap();
        assert_eq!(kinds(c), ["model_attributes_type"]);
        // invalid JSON ends the request
        let mut c = Checks::new();
        let Err(ApiError::Validation(items)) = Body::parse(&json_headers(), b"{bad", &mut c) else {
            panic!("expected json_invalid");
        };
        assert_eq!(items[0].kind, "json_invalid");
        assert_eq!(items[0].loc, crate::loc!["body", 1]);
    }

    #[test]
    fn dates_like_pydantic() {
        // checked against pydantic 2 (python mode, P4-5 probe)
        let mut c = Checks::new();
        let b = Body::parse(
            &json_headers(),
            br#"{"a":"2020-05-17","b":"2020-05-17T00:00:00Z","c":1589673600,"d":"1589673600",
                "e":"2020-05-17 10:00","f":"2020-02-30","g":"","h":true,"i":1589673600000}"#,
            &mut c,
        )
        .unwrap();
        for name in ["a", "b", "c", "d", "i"] {
            assert_eq!(
                b.date(&mut c, name).as_deref(),
                Some("2020-05-17"),
                "{name}"
            );
        }
        for name in ["e", "f", "g", "h"] {
            assert_eq!(b.date(&mut c, name), None, "{name}");
        }
        let Err(ApiError::Validation(items)) = c.finish() else {
            panic!("expected 422");
        };
        let got: Vec<(&str, &str)> = items.iter().map(|i| (i.kind, i.msg.as_str())).collect();
        assert_eq!(
            got,
            [
                (
                    "date_from_datetime_inexact",
                    "Datetimes provided to dates should have zero time - e.g. be exact dates"
                ),
                (
                    "date_from_datetime_parsing",
                    "Input should be a valid date or datetime, day value is outside expected range"
                ),
                (
                    "date_from_datetime_parsing",
                    "Input should be a valid date or datetime, input is too short"
                ),
                ("date_type", "Input should be a valid date"),
            ]
        );
    }

    #[test]
    fn fields_like_pydantic() {
        let mut c = Checks::new();
        let b = Body::parse(
            &json_headers(),
            br#"{"latitude":"1.5","longitude":true,"f":1.0,"g":"yes","s":null}"#,
            &mut c,
        )
        .unwrap();
        assert_eq!(b.float(&mut c, "latitude"), Some(1.5));
        assert_eq!(b.float(&mut c, "longitude"), Some(1.0));
        assert_eq!(b.bool(&mut c, "f"), Some(true));
        assert_eq!(b.bool(&mut c, "g"), Some(true));
        assert_eq!(b.opt_str(&mut c, "s"), Some(None));
        assert_eq!(b.opt_float(&mut c, "absent"), Some(None));
        assert!(kinds(c).is_empty());

        let mut c = Checks::new();
        let b = Body::parse(
            &json_headers(),
            br#"{"latitude":"abc","longitude":null,"f":2,"g":null,"s":5,"m":"x"}"#,
            &mut c,
        )
        .unwrap();
        b.float(&mut c, "latitude");
        b.float(&mut c, "longitude");
        b.bool(&mut c, "f");
        b.bool(&mut c, "g");
        b.opt_str(&mut c, "s");
        b.literal(&mut c, "m", &["keep_original", "replace_original"]);
        b.float(&mut c, "absent");
        assert_eq!(
            kinds(c),
            [
                "float_parsing",
                "float_type",
                "bool_parsing",
                "bool_type",
                "string_type",
                "literal_error",
                "missing"
            ]
        );
    }
}
