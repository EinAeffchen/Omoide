//! Form bodies as Starlette's `request.form()` reads them for FastAPI's
//! `File(...)`/`Form(...)` parameters (probed on FastAPI, P4-4).
//!
//! Only the exact media types `multipart/form-data` and
//! `application/x-www-form-urlencoded` are parsed (case-sensitive, like
//! Starlette's comparison); any other body is an empty form. A multipart
//! type without a boundary answers 400 `Missing boundary in multipart.`, a
//! body python-multipart can't parse 400 `Invalid multipart data.`. A part
//! is a file when its `Content-Disposition` has a `filename` parameter
//! (even an empty one). A repeated field keeps its last value.

use axum::http::{HeaderMap, header};
use serde_json::{Map, Value};

use crate::error::{ApiError, ApiResult, ValidationItem};
use crate::params::Checks;

#[derive(Debug, Clone, PartialEq)]
pub enum FormValue {
    File { filename: String, data: Vec<u8> },
    Text(String),
}

#[derive(Debug, Default)]
pub struct Form(Vec<(String, FormValue)>);

impl Form {
    /// The field's last value.
    pub fn get(&self, name: &str) -> Option<&FormValue> {
        self.0.iter().rev().find(|(k, _)| k == name).map(|(_, v)| v)
    }

    /// Reads the body like Starlette; parse failures end the request with
    /// their 400.
    pub fn parse(headers: &HeaderMap, body: &[u8]) -> ApiResult<Form> {
        let content_type = headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let mut parts = content_type.split(';');
        let media_type = parts.next().unwrap_or("").trim();
        match media_type {
            "multipart/form-data" => {
                let boundary = parts.find_map(|p| {
                    let (k, v) = p.trim().split_once('=')?;
                    (k.trim().eq_ignore_ascii_case("boundary"))
                        .then(|| v.trim().trim_matches('"').to_string())
                });
                let Some(boundary) = boundary.filter(|b| !b.is_empty()) else {
                    return Err(ApiError::bad_request("Missing boundary in multipart."));
                };
                parse_multipart(body, boundary.as_bytes())
                    .ok_or_else(|| ApiError::bad_request("Invalid multipart data."))
            }
            "application/x-www-form-urlencoded" => Ok(Form(
                form_urlencoded::parse(body)
                    .map(|(k, v)| (k.into_owned(), FormValue::Text(v.into_owned())))
                    .collect(),
            )),
            _ => Ok(Form::default()),
        }
    }

    /// An `UploadFile = File(...)` parameter: its bytes, or the 422 entry
    /// (`missing`, or `value_error` for a text value).
    pub fn file(&self, name: &str, checks: &mut Checks) -> Option<&[u8]> {
        match self.get(name) {
            Some(FormValue::File { data, .. }) => Some(data),
            Some(FormValue::Text(text)) => {
                let mut ctx = Map::new();
                ctx.insert("error".into(), Value::Object(Map::new()));
                checks.push(
                    ValidationItem::new(
                        "value_error",
                        crate::loc!["body", name],
                        "Value error, Expected UploadFile, received: <class 'str'>",
                        Value::from(text.as_str()),
                    )
                    .with_ctx(ctx),
                );
                None
            }
            None => {
                checks.push(ValidationItem::missing(crate::loc!["body", name]));
                None
            }
        }
    }
}

fn find(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    haystack
        .get(from..)?
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|i| i + from)
}

/// The parameters of a `Content-Disposition: form-data; …` header.
fn disposition_params(value: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut rest = value.split_once(';').map_or("", |(_, r)| r);
    loop {
        rest = rest.trim_start_matches([' ', '\t', ';']);
        let Some(eq) = rest.find('=') else { break };
        let key = rest[..eq].trim().to_ascii_lowercase();
        let after = &rest[eq + 1..];
        let (val, next) = if let Some(quoted) = after.strip_prefix('"') {
            // a quoted value; `\"` and `\\` escapes
            let mut v = String::new();
            let mut chars = quoted.char_indices();
            let mut end = quoted.len();
            while let Some((i, ch)) = chars.next() {
                match ch {
                    '\\' => {
                        if let Some((_, n)) = chars.next() {
                            v.push(n);
                        }
                    }
                    '"' => {
                        end = i + 1;
                        break;
                    }
                    _ => v.push(ch),
                }
            }
            (v, &quoted[end.min(quoted.len())..])
        } else {
            let end = after.find(';').unwrap_or(after.len());
            (after[..end].trim().to_string(), &after[end..])
        };
        out.push((key, val));
        rest = next;
    }
    out
}

/// A `multipart/form-data` body; `None` when it isn't well formed.
fn parse_multipart(body: &[u8], boundary: &[u8]) -> Option<Form> {
    let mut delimiter = b"--".to_vec();
    delimiter.extend_from_slice(boundary);
    let mut next_delimiter = b"\r\n".to_vec();
    next_delimiter.extend_from_slice(&delimiter);

    let mut pos = 0;
    while body[pos..].starts_with(b"\r\n") {
        pos += 2;
    }
    if !body[pos..].starts_with(&delimiter) {
        return None;
    }
    pos += delimiter.len();
    let mut fields = Vec::new();
    loop {
        if body[pos..].starts_with(b"--") {
            return Some(Form(fields)); // closing delimiter: the epilogue is ignored
        }
        // transport padding, then the CRLF ending the delimiter line
        while matches!(body.get(pos), Some(b' ' | b'\t')) {
            pos += 1;
        }
        if !body[pos..].starts_with(b"\r\n") {
            return None;
        }
        pos += 2;
        let (header_text, data_start) = if body[pos..].starts_with(b"\r\n") {
            ("", pos + 2) // a part without headers
        } else {
            let end = find(body, b"\r\n\r\n", pos)?;
            (std::str::from_utf8(&body[pos..end]).ok()?, end + 4)
        };
        let data_end = find(body, &next_delimiter, data_start)?;
        let data = &body[data_start..data_end];
        pos = data_end + next_delimiter.len();

        let mut name = None;
        let mut filename = None;
        for line in header_text.split("\r\n").filter(|l| !l.is_empty()) {
            let (key, value) = line.split_once(':')?;
            if key.trim().eq_ignore_ascii_case("content-disposition") {
                for (k, v) in disposition_params(value.trim()) {
                    match k.as_str() {
                        "name" => name = Some(v),
                        "filename" => filename = Some(v),
                        _ => {}
                    }
                }
            }
        }
        let Some(name) = name else { continue };
        let value = match filename {
            Some(filename) => FormValue::File {
                filename,
                data: data.to_vec(),
            },
            None => FormValue::Text(String::from_utf8_lossy(data).into_owned()),
        };
        fields.push((name, value));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn headers(ct: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(header::CONTENT_TYPE, HeaderValue::from_str(ct).unwrap());
        h
    }

    fn detail(r: ApiResult<Form>) -> String {
        match r {
            Err(ApiError::Http { detail, .. }) => detail.as_str().unwrap().to_string(),
            other => panic!("{other:?}"),
        }
    }

    const MP: &str = "multipart/form-data; boundary=zzz";

    #[test]
    fn files_text_and_last_value() {
        let body =
            b"--zzz\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.jpg\"\r\n\
            Content-Type: image/jpeg\r\n\r\n1\r\n--zzz\r\nContent-Disposition: form-data; \
            name=\"file\"; filename=\"\"\r\n\r\nxy\r\n--zzz\r\nContent-Disposition: form-data; \
            name=\"t\"\r\n\r\ntext\r\n--zzz--\r\n";
        let form = Form::parse(&headers(MP), body).unwrap();
        assert_eq!(
            form.get("file"),
            Some(&FormValue::File {
                filename: String::new(),
                data: b"xy".to_vec()
            })
        );
        assert_eq!(form.get("t"), Some(&FormValue::Text("text".into())));
    }

    #[test]
    fn starlette_errors_and_empty_forms() {
        assert_eq!(
            detail(Form::parse(&headers(MP), b"garbage")),
            "Invalid multipart data."
        );
        assert_eq!(
            detail(Form::parse(&headers("multipart/form-data"), b"x")),
            "Missing boundary in multipart."
        );
        let upper = b"--zzz\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a\"\r\n\r\nabc\r\n--zzz--\r\n";
        let form = Form::parse(&headers("Multipart/Form-Data; boundary=zzz"), upper).unwrap();
        assert!(form.get("file").is_none());
        let form = Form::parse(&headers(MP), b"--zzz--\r\n").unwrap();
        assert!(form.get("file").is_none());
        let form = Form::parse(&headers("application/x-www-form-urlencoded"), b"file=abc").unwrap();
        let mut checks = Checks::new();
        assert!(form.file("file", &mut checks).is_none());
        assert!(checks.finish().is_err());
    }
}
