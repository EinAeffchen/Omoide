//! Starlette's `CORSMiddleware` as `main.py` configures it:
//! `allow_origins=[DOMAIN env, "http://localhost:5173"]`, credentials on,
//! all methods and headers.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

/// `allow_methods=["*"]` expands to Starlette's `ALL_METHODS`.
const ALL_METHODS: &str = "DELETE, GET, HEAD, OPTIONS, PATCH, POST, PUT, QUERY";
const PREFLIGHT_VARY: &str = "Origin, Access-Control-Request-Method, Access-Control-Request-Headers, Access-Control-Request-Private-Network";

#[derive(Debug, Clone)]
pub struct Cors {
    origins: Vec<String>,
}

impl Cors {
    /// `[os.environ.get("DOMAIN", ""), "http://localhost:5173"]`.
    pub fn from_env() -> Cors {
        Cors::new(vec![
            std::env::var("DOMAIN").unwrap_or_default(),
            "http://localhost:5173".into(),
        ])
    }

    pub fn new(origins: Vec<String>) -> Cors {
        Cors { origins }
    }

    fn allowed(&self, origin: &str) -> bool {
        self.origins.iter().any(|o| o == origin)
    }

    fn preflight(&self, headers: &HeaderMap, origin: &str) -> Response {
        let mut failures = Vec::new();
        let mut out = HeaderMap::new();
        out.insert(header::VARY, HeaderValue::from_static(PREFLIGHT_VARY));
        out.insert(
            header::ACCESS_CONTROL_ALLOW_METHODS,
            HeaderValue::from_static(ALL_METHODS),
        );
        out.insert(
            header::ACCESS_CONTROL_MAX_AGE,
            HeaderValue::from_static("600"),
        );
        out.insert(
            header::ACCESS_CONTROL_ALLOW_CREDENTIALS,
            HeaderValue::from_static("true"),
        );
        if self.allowed(origin) {
            if let Ok(v) = HeaderValue::from_str(origin) {
                out.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, v);
            }
        } else {
            failures.push("origin");
        }
        let method = headers
            .get(header::ACCESS_CONTROL_REQUEST_METHOD)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        if !ALL_METHODS.split(", ").any(|m| m == method) {
            failures.push("method");
        }
        if let Some(requested) = headers.get(header::ACCESS_CONTROL_REQUEST_HEADERS) {
            out.insert(header::ACCESS_CONTROL_ALLOW_HEADERS, requested.clone());
        }
        if headers.contains_key("access-control-request-private-network") {
            failures.push("private-network");
        }
        let (status, text) = if failures.is_empty() {
            (StatusCode::OK, "OK".to_string())
        } else {
            (
                StatusCode::BAD_REQUEST,
                format!("Disallowed CORS {}", failures.join(", ")),
            )
        };
        let mut r = (status, text).into_response();
        r.headers_mut().extend(out);
        r.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/plain; charset=utf-8"),
        );
        r
    }
}

fn append_vary_origin(headers: &mut HeaderMap) {
    let mut parts: Vec<String> = headers
        .get_all(header::VARY)
        .iter()
        .filter_map(|v| v.to_str().ok().map(str::to_owned))
        .collect();
    parts.push("Origin".into());
    if let Ok(v) = HeaderValue::from_str(&parts.join(", ")) {
        headers.insert(header::VARY, v);
    }
}

pub async fn cors(State(cors): State<Arc<Cors>>, req: Request<Body>, next: Next) -> Response {
    let origin = req
        .headers()
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    if let Some(origin) = &origin
        && req.method() == axum::http::Method::OPTIONS
        && req
            .headers()
            .contains_key(header::ACCESS_CONTROL_REQUEST_METHOD)
    {
        return cors.preflight(req.headers(), origin);
    }
    let mut response = next.run(req).await;
    let headers = response.headers_mut();
    match origin {
        Some(origin) => {
            headers.insert(
                header::ACCESS_CONTROL_ALLOW_CREDENTIALS,
                HeaderValue::from_static("true"),
            );
            if cors.allowed(&origin)
                && let Ok(v) = HeaderValue::from_str(&origin)
            {
                headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, v);
            }
            append_vary_origin(headers);
        }
        // Starlette adds `Vary: Origin` to every response when the origins
        // are an explicit list
        None => append_vary_origin(headers),
    }
    response
}
