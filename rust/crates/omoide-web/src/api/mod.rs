//! Same-origin REST client. `Dioxus.toml` supplies development proxies.
pub mod detail;
pub mod library;
pub mod media;
pub mod search;
pub mod tasks;
pub mod visualizations;

/// Aborts browser reads when their owning future is canceled or unmounted.
pub(crate) struct RequestAbort(Option<web_sys::AbortController>);
impl RequestAbort {
    pub fn new() -> Self {
        #[cfg(target_arch = "wasm32")]
        {
            Self(web_sys::AbortController::new().ok())
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            Self(None)
        }
    }
    pub fn signal(&self) -> Option<web_sys::AbortSignal> {
        self.0.as_ref().map(|controller| controller.signal())
    }
}
impl Drop for RequestAbort {
    fn drop(&mut self) {
        #[cfg(target_arch = "wasm32")]
        if let Some(controller) = &self.0 {
            controller.abort();
        }
    }
}

use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApiError {
    /// None for transport, serialization and decoding failures.
    pub status: Option<u16>,
    pub message: String,
    pub aborted: bool,
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for ApiError {}

impl ApiError {
    fn local(message: impl ToString) -> Self {
        Self {
            status: None,
            message: message.to_string(),
            aborted: false,
        }
    }

    pub fn http(status: u16, text: &str) -> Self {
        let value = serde_json::from_str::<Value>(text).ok();
        let detail = value.as_ref().and_then(|v| v.get("detail"));
        let message = detail
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| {
                detail
                    .and_then(|d| d.get("message"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .or_else(|| {
                detail
                    .and_then(Value::as_array)
                    .filter(|a| !a.is_empty())
                    .map(|items| {
                        items
                            .iter()
                            .map(|d| {
                                d.get("msg")
                                    .and_then(Value::as_str)
                                    .map(str::to_owned)
                                    .unwrap_or_else(|| d.to_string())
                            })
                            .collect::<Vec<_>>()
                            .join("; ")
                    })
            })
            .unwrap_or_else(|| {
                crate::i18n::tr("Request failed ({0})", &[("0", format!("{:}", status))])
            });
        Self {
            status: Some(status),
            // Fixed server messages have catalog entries; anything else stays as sent.
            message: crate::i18n::t(&message),
            aborted: false,
        }
    }
}

/// Query parameters retain insertion order and repeated keys. `push` skips
/// empty values like React's buildQuery; `push_empty` preserves folder="".
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Query(Vec<(String, String)>);

impl Query {
    pub fn push(mut self, key: &str, value: impl ToString) -> Self {
        let value = value.to_string();
        if !value.is_empty() {
            self.0.push((key.to_owned(), value));
        }
        self
    }

    pub fn optional(self, key: &str, value: Option<impl ToString>) -> Self {
        match value {
            Some(v) => self.push(key, v),
            None => self,
        }
    }

    pub fn push_empty(mut self, key: &str, value: impl ToString) -> Self {
        self.0.push((key.to_owned(), value.to_string()));
        self
    }

    pub fn append_to(&self, path: &str) -> String {
        if self.0.is_empty() {
            return path.to_owned();
        }
        let query = form_urlencoded::Serializer::new(String::new())
            .extend_pairs(&self.0)
            .finish();
        format!(
            "{path}{}{query}",
            if path.contains('?') { "&" } else { "?" }
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
    Put,
    Patch,
    Delete,
    Head,
    Options,
}

impl Method {
    fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Patch => "PATCH",
            Self::Delete => "DELETE",
            Self::Head => "HEAD",
            Self::Options => "OPTIONS",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ApiClient {
    presentation_mode: bool,
}

impl ApiClient {
    pub async fn get<T: DeserializeOwned>(
        &self,
        path: &str,
        query: Query,
        signal: Option<web_sys::AbortSignal>,
    ) -> Result<T, ApiError> {
        self.request(Method::Get, path)
            .query(query)
            .abort_signal(signal)
            .read()
            .await
    }
    pub async fn action(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value, ApiError> {
        let request = self.request(method, path);
        let request = if let Some(body) = body {
            request.json(&body)?
        } else {
            request
        };
        request
            .send::<Value>()
            .await
            .map(|v| v.unwrap_or(Value::Null))
    }
    pub fn new(presentation_mode: bool) -> Self {
        Self { presentation_mode }
    }

    pub fn request(&self, method: Method, path: &str) -> ApiRequest {
        ApiRequest {
            client: *self,
            method,
            path: path.to_owned(),
            query: Query::default(),
            body: None,
            signal: None,
        }
    }

    fn check(&self, method: Method, path: &str) -> Result<(), ApiError> {
        // Keep requests same-origin and inside the API; the dev proxy owns the host.
        if !path.starts_with("/api/") || path.contains('#') {
            return Err(ApiError::local(
                "API paths must start with /api/ and have no fragment.",
            ));
        }
        let read = matches!(method, Method::Get | Method::Head | Method::Options)
            || method == Method::Post && path.split('?').next() == Some("/api/search/by-image");
        if self.presentation_mode && !read {
            return Err(ApiError::http(
                403,
                r#"{"detail":"Not allowed in presentation mode."}"#,
            ));
        }
        Ok(())
    }
}

enum Body {
    Json(String),
    Form(web_sys::FormData),
}

pub struct ApiRequest {
    client: ApiClient,
    method: Method,
    path: String,
    query: Query,
    body: Option<Body>,
    signal: Option<web_sys::AbortSignal>,
}

impl ApiRequest {
    pub fn query(mut self, query: Query) -> Self {
        self.query = query;
        self
    }

    pub fn json(mut self, body: &impl Serialize) -> Result<Self, ApiError> {
        self.body = Some(Body::Json(
            serde_json::to_string(body).map_err(ApiError::local)?,
        ));
        Ok(self)
    }

    pub fn form(mut self, body: web_sys::FormData) -> Self {
        self.body = Some(Body::Form(body));
        self
    }

    pub fn abort_signal(mut self, signal: Option<web_sys::AbortSignal>) -> Self {
        self.signal = signal;
        self
    }

    /// None represents an empty successful response (e.g. HTTP 204).
    pub async fn send<T: DeserializeOwned>(self) -> Result<Option<T>, ApiError> {
        self.client.check(self.method, &self.path)?;
        let mut request = gloo_net::http::RequestBuilder::new(&self.query.append_to(&self.path))
            .method(self.method.as_str().parse().expect("static HTTP method"))
            .abort_signal(self.signal.as_ref());
        let request = match self.body {
            Some(Body::Json(json)) => {
                request = request.header("Content-Type", "application/json");
                request.body(json)
            }
            Some(Body::Form(form)) => request.body(form),
            None => request.build(),
        }
        .map_err(ApiError::local)?;
        let response = request.send().await.map_err(|e| {
            let mut error = ApiError::local(e);
            error.aborted = self.signal.as_ref().is_some_and(|s| s.aborted());
            error
        })?;
        let status = response.status();
        let text = response.text().await.map_err(ApiError::local)?;
        if !response.ok() {
            return Err(ApiError::http(status, &text));
        }
        if text.is_empty() {
            return Ok(None);
        }
        serde_json::from_str(&text).map(Some).map_err(|e| {
            ApiError::local(crate::i18n::tr(
                "Invalid API response: {0}",
                &[("0", format!("{:}", e))],
            ))
        })
    }

    pub async fn read<T: DeserializeOwned>(self) -> Result<T, ApiError> {
        self.send().await?.ok_or_else(|| {
            ApiError::local(crate::i18n::text("The API returned an empty response."))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_encodes_unicode_arrays_and_false_and_preserves_explicit_empty_folder() {
        let query = Query::default()
            .push("tags", "sea & sky")
            .push("tags", "日本")
            .push("recursive", false)
            .push("limit", 0)
            .push("cursor", "")
            .optional("missing", None::<String>)
            .push_empty("folder", "");
        assert_eq!(
            query.append_to("/api/media/"),
            "/api/media/?tags=sea+%26+sky&tags=%E6%97%A5%E6%9C%AC&recursive=false&limit=0&folder="
        );
        assert_eq!(
            Query::default()
                .push("limit", 2)
                .append_to("/api/media/?sort=newest"),
            "/api/media/?sort=newest&limit=2"
        );
    }

    #[test]
    fn errors_cover_fastapi_detail_shapes_and_non_json() {
        for (body, expected) in [
            (r#"{"detail":"Missing"}"#, "Missing"),
            (r#"{"detail":{"message":"Busy"}}"#, "Busy"),
            (
                r#"{"detail":[{"msg":"Required"},{"msg":"Invalid"}]}"#,
                "Required; Invalid",
            ),
            ("<html>Bad gateway</html>", "Request failed (422)"),
        ] {
            let error = ApiError::http(422, body);
            assert_eq!(error.message, expected);
            assert_eq!(error.status, Some(422));
        }
    }

    #[test]
    fn guard_blocks_writes_before_fetch_but_permits_read_only_post() {
        let client = ApiClient::new(true);
        assert_eq!(
            client
                .check(Method::Delete, "/api/media/42")
                .unwrap_err()
                .status,
            Some(403)
        );
        assert!(client.check(Method::Get, "/api/media/images").is_ok());
        assert!(
            client
                .check(Method::Delete, "/api/search/by-image")
                .is_err()
        );
        assert!(
            client
                .check(Method::Post, "/api/search/by-image?limit=2")
                .is_ok()
        );
        assert!(
            client
                .check(Method::Post, "/api/search/by-image/other")
                .is_err()
        );
        assert!(
            client
                .check(Method::Get, "https://other.example/api/media/")
                .is_err()
        );
        assert!(
            ApiClient::new(false)
                .check(Method::Delete, "/api/media/42")
                .is_ok()
        );
    }
}
