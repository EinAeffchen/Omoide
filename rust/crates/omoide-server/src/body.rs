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
            return Ok(Body { object: None });
        }
        let content_type = headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let value = if !content_type.is_empty() && is_json_content_type(content_type) {
            let Ok(text) = std::str::from_utf8(bytes) else {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "There was an error parsing the body",
                ));
            };
            match serde_json::from_str::<Value>(text) {
                Ok(v) => v,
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
            Value::from(String::from_utf8_lossy(bytes).into_owned())
        };
        match value {
            Value::Object(object) => Ok(Body {
                object: Some(object),
            }),
            other => {
                checks.push(ValidationItem::new(
                    "model_attributes_type",
                    crate::loc!["body"],
                    "Input should be a valid dictionary or object to extract fields from",
                    other,
                ));
                Ok(Body { object: None })
            }
        }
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
        match object.get(name) {
            Some(v) => Ok(Some(v)),
            None if required => {
                checks.push(ValidationItem::new(
                    "missing",
                    crate::loc!["body", name],
                    "Field required",
                    Value::Object(object.clone()),
                ));
                Err(())
            }
            None => Ok(None),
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
