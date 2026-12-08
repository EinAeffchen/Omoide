//! FastAPI's error shapes: `HTTPException` → `{"detail": …}` with its status,
//! request validation → 422 `{"detail": [{type, loc, msg, input[, ctx]}]}`,
//! anything unhandled → 500 `Internal Server Error` (text, from Starlette's
//! `ServerErrorMiddleware`).

use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Map, Value, json};

/// One pydantic error entry of a 422 response.
#[derive(Debug, Clone, PartialEq)]
pub struct ValidationItem {
    pub kind: &'static str,
    pub loc: Vec<Value>,
    pub msg: String,
    pub input: Value,
    pub ctx: Option<Map<String, Value>>,
}

impl ValidationItem {
    pub fn new(kind: &'static str, loc: Vec<Value>, msg: impl Into<String>, input: Value) -> Self {
        ValidationItem {
            kind,
            loc,
            msg: msg.into(),
            input,
            ctx: None,
        }
    }

    pub fn with_ctx(mut self, ctx: Map<String, Value>) -> Self {
        self.ctx = Some(ctx);
        self
    }

    /// `{"type": "missing", …, "msg": "Field required", "input": null}`.
    pub fn missing(loc: Vec<Value>) -> Self {
        ValidationItem::new("missing", loc, "Field required", Value::Null)
    }

    fn to_json(&self) -> Value {
        let mut m = Map::new();
        m.insert("type".into(), Value::from(self.kind));
        m.insert("loc".into(), Value::Array(self.loc.clone()));
        m.insert("msg".into(), Value::from(self.msg.clone()));
        m.insert("input".into(), self.input.clone());
        if let Some(ctx) = &self.ctx {
            m.insert("ctx".into(), Value::Object(ctx.clone()));
        }
        Value::Object(m)
    }
}

/// `loc` entries: `loc!["path", "media_id"]`.
#[macro_export]
macro_rules! loc {
    ($($part:expr),* $(,)?) => { vec![$(serde_json::Value::from($part)),*] };
}

/// An error a route returns.
#[derive(Debug)]
pub enum ApiError {
    /// `HTTPException(status_code, detail)`.
    Http { status: StatusCode, detail: Value },
    /// `RequestValidationError`: 422 with the collected items.
    Validation(Vec<ValidationItem>),
    /// An unhandled exception: logged, answered with a plain 500.
    Internal(String),
}

impl ApiError {
    pub fn new(status: StatusCode, detail: impl Into<String>) -> ApiError {
        ApiError::Http {
            status,
            detail: Value::from(detail.into()),
        }
    }

    pub fn not_found(detail: impl Into<String>) -> ApiError {
        ApiError::new(StatusCode::NOT_FOUND, detail)
    }

    pub fn bad_request(detail: impl Into<String>) -> ApiError {
        ApiError::new(StatusCode::BAD_REQUEST, detail)
    }

    pub fn forbidden(detail: impl Into<String>) -> ApiError {
        ApiError::new(StatusCode::FORBIDDEN, detail)
    }

    pub fn internal(error: impl std::fmt::Display) -> ApiError {
        ApiError::Internal(error.to_string())
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(e: sqlx::Error) -> ApiError {
        ApiError::internal(e)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        match self {
            ApiError::Http { status, detail } => {
                (status, axum::Json(json!({ "detail": detail }))).into_response()
            }
            ApiError::Validation(items) => {
                let detail: Vec<Value> = items.iter().map(ValidationItem::to_json).collect();
                (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    axum::Json(json!({ "detail": detail })),
                )
                    .into_response()
            }
            ApiError::Internal(message) => {
                tracing::error!("Exception in ASGI application: {message}");
                internal_server_error()
            }
        }
    }
}

/// Starlette's `ServerErrorMiddleware` answer.
pub fn internal_server_error() -> Response {
    let mut r = (StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error").into_response();
    r.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    r
}

/// The JSON 405 Starlette's router answers when a path matches but the
/// method does not (`Allow` is set by the caller).
pub fn method_not_allowed() -> Response {
    ApiError::new(StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed").into_response()
}

pub type ApiResult<T> = Result<T, ApiError>;
