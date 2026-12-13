//! P4-1: the server skeleton against the behavior probed on FastAPI
//! (routing fallbacks, error shapes, CORS, presentation guard, file routes).
//!
//! `cargo test -p omoide-server --features load-dynamic`

use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use axum::routing::post;
use http_body_util::BodyExt;
use omoide_config::{AppSettings, MediaDirectory, RuntimeEnv};
use omoide_server::AppState;
use omoide_server::app::router_with_cors;
use omoide_server::cors::Cors;
use serde_json::{Value, json};
use tower::ServiceExt;

struct Fixture {
    dir: tempfile::TempDir,
    state: Arc<AppState>,
}

impl Fixture {
    fn path(&self, rel: &str) -> PathBuf {
        self.dir.path().join(rel)
    }

    fn app(&self) -> Router {
        router_with_cors(
            self.state.clone(),
            Cors::new(vec![String::new(), "http://localhost:5173".into()]),
        )
    }

    async fn send(&self, req: Request<Body>) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
        let r = self.app().oneshot(req).await.unwrap();
        let (parts, body) = r.into_parts();
        let bytes = body.collect().await.unwrap().to_bytes().to_vec();
        (parts.status, parts.headers, bytes)
    }

    async fn get(&self, uri: &str) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
        self.send(Request::get(uri).body(Body::empty()).unwrap())
            .await
    }

    fn set_presentation(&self, on: bool) {
        let mut s = (*self.state.settings()).clone();
        s.general.presentation_mode = on;
        self.state.set_settings(s);
    }
}

fn json_of(body: &[u8]) -> Value {
    serde_json::from_slice(body).unwrap()
}

async fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for d in ["data", "media", "outside", "web/assets"] {
        std::fs::create_dir_all(root.join(d)).unwrap();
    }
    std::fs::write(
        root.join("web/index.html"),
        "<html><head><title>x</title></head>\r\n<body></body></html>\r",
    )
    .unwrap();
    std::fs::write(root.join("web/assets/app.js"), "console.log(1)").unwrap();
    std::fs::write(root.join("media/a.jpg"), b"jpegbytes").unwrap();
    std::fs::write(root.join("outside/moved.jpg"), b"moved").unwrap();
    std::fs::write(root.join("outside/secret.txt"), b"secret").unwrap();

    let mut settings = AppSettings::default();
    settings.general.data_dir = root.join("data");
    settings.general.static_dir = root.join("web");
    settings.general.media_dirs = vec![MediaDirectory {
        path: root.join("media"),
        read_only: true,
    }];
    let thumbs = settings.general.thumb_dir().join("media/0");
    std::fs::create_dir_all(&thumbs).unwrap();
    std::fs::write(thumbs.join("1.jpg"), b"0123456789").unwrap();
    std::fs::create_dir_all(settings.general.database_path().parent().unwrap()).unwrap();
    let pool = omoide_db::connect(&settings.general.database_path())
        .await
        .unwrap();
    omoide_db::prepare_database(&pool, 512).await.unwrap();
    let moved = omoide_config::pypath::resolve_path_safe(&root.join("outside/moved.jpg"));
    sqlx::query(
        "INSERT INTO media (id, path, filename, size, inserted_at, created_at, views, is_favorite, \
         faces_extracted, embeddings_created, ran_auto_tagging, extracted_scenes, missing_since, \
         duration) VALUES (1, ?, 'moved.jpg', 5, '2026-01-01 00:00:00', '2026-01-01 00:00:00', 0, 0, \
         0, 0, 0, 0, NULL, NULL)",
    )
    .bind(moved.to_string_lossy().into_owned())
    .execute(&pool)
    .await
    .unwrap();
    let state = AppState::new(
        RuntimeEnv::isolated(root.join("config")),
        settings,
        pool,
        tokio::runtime::Handle::current(),
    );
    Fixture { dir, state }
}

#[tokio::test(flavor = "multi_thread")]
async fn api_fallback_and_frontend_deep_links() {
    let f = fixture().await;
    for uri in ["/", "/some/page", "/medium/1", "/apiary"] {
        let (status, headers, body) = f.get(uri).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert_eq!(
            headers[header::CACHE_CONTROL],
            "no-cache, max-age=0, must-revalidate"
        );
        assert_eq!(headers[header::CONTENT_TYPE], "text/html; charset=utf-8");
        let html = String::from_utf8(body).unwrap();
        // Python reads the page in text mode: universal newlines
        assert!(html.ends_with("</head>\n<body></body></html>\n"), "{html}");
        assert!(html.contains(&format!(
            "<script>window.runtimeConfig = {{\"VITE_API_PRESENTATION_MODE\": \"false\", \
             \"VITE_API_ENABLE_PEOPLE\": \"true\", \"VITE_API_MEME_MODE\": \"false\", \
             \"VIDEO_CONVERT_ON_THE_FLY\": \"false\", \"VITE_API_EVENTS_ENABLED\": \"true\", \
             \"PERSON_RELATIONSHIP_MAX_NODES\": \"100\", \"APP_VERSION\": \"{}\"}};</script></head>",
            f.state.version
        )));
    }
    for uri in ["/api", "/api/", "/api/nope", "/api/media/1/stream/"] {
        let (status, headers, body) = f.get(uri).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
        assert_eq!(headers[header::CONTENT_TYPE], "application/json");
        assert_eq!(json_of(&body), json!({"detail": "Not Found"}));
        let (status, headers, body) = f
            .send(Request::head(uri).body(Body::empty()).unwrap())
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
        assert_eq!(headers[header::CONTENT_TYPE], "application/json");
        assert!(body.is_empty());
    }
    // unknown API paths are 404 for every method, wrong trailing slash included
    for (method, uri) in [
        ("POST", "/api/nope"),
        ("DELETE", "/api/media/1/"),
        ("PUT", "/api/media/1/stream/"),
    ] {
        let (status, _, body) = f
            .send(
                Request::builder()
                    .method(method)
                    .uri(uri)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {uri}");
        assert_eq!(json_of(&body), json!({"detail": "Not Found"}));
    }
    // existing API paths answer real requests; the right path keeps working
    let (status, _, _) = f.get("/api/media/1").await;
    assert_eq!(status, StatusCode::OK);
    for (method, uri) in [("DELETE", "/some/page"), ("POST", "/api/media/1/stream")] {
        let (status, headers, body) = f
            .send(
                Request::builder()
                    .method(method)
                    .uri(uri)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{method} {uri}");
        assert!(headers.contains_key(header::ALLOW));
        assert_eq!(json_of(&body), json!({"detail": "Method Not Allowed"}));
    }
    // no index.html: plain 404
    std::fs::remove_file(f.path("web/index.html")).unwrap();
    let (status, headers, body) = f.get("/page").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(!headers.contains_key(header::CONTENT_TYPE));
    assert_eq!(body, b"Frontend not found");
}

#[tokio::test(flavor = "multi_thread")]
async fn validation_and_http_errors() {
    let f = fixture().await;
    let (status, _, body) = f.get("/api/media/abc/stream?start=x").await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        json_of(&body),
        json!({"detail": [
            {"type": "int_parsing", "loc": ["path", "media_id"], "msg": "Input should be a valid integer, unable to parse string as an integer", "input": "abc"},
            {"type": "float_parsing", "loc": ["query", "start"], "msg": "Input should be a valid number, unable to parse string as a number", "input": "x"}
        ]})
    );
    let (status, _, body) = f.get("/api/media/1/stream?start=-1").await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        json_of(&body),
        json!({"detail": [{"type": "greater_than_equal", "loc": ["query", "start"], "msg": "Input should be greater than or equal to 0", "input": "-1", "ctx": {"ge": 0.0}}]})
    );
    // media 1 is a photo (no duration), 2 doesn't exist
    for uri in ["/api/media/1/stream", "/api/media/2/stream?start=1.5"] {
        let (status, _, body) = f.get(uri).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(json_of(&body), json!({"detail": "Video not found"}));
    }
    let (status, _, body) = f.get("/api/media/1/converted").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        json_of(&body),
        json!({"detail": "No converted copy exists for this media"})
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn cors_like_starlette() {
    let f = fixture().await;
    let preflight = |origin: &str| {
        Request::builder()
            .method("OPTIONS")
            .uri("/api/media/1/stream")
            .header(header::ORIGIN, origin)
            .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
            .header(header::ACCESS_CONTROL_REQUEST_HEADERS, "content-type,x-foo")
            .body(Body::empty())
            .unwrap()
    };
    let (status, h, body) = f.send(preflight("http://localhost:5173")).await;
    assert_eq!(
        (status, body.as_slice()),
        (StatusCode::OK, b"OK".as_slice())
    );
    assert_eq!(
        h[header::ACCESS_CONTROL_ALLOW_ORIGIN],
        "http://localhost:5173"
    );
    assert_eq!(
        h[header::ACCESS_CONTROL_ALLOW_HEADERS],
        "content-type,x-foo"
    );
    assert_eq!(
        h[header::ACCESS_CONTROL_ALLOW_METHODS],
        "DELETE, GET, HEAD, OPTIONS, PATCH, POST, PUT, QUERY"
    );
    assert_eq!(h[header::ACCESS_CONTROL_MAX_AGE], "600");
    assert_eq!(h[header::ACCESS_CONTROL_ALLOW_CREDENTIALS], "true");
    let (status, h, body) = f.send(preflight("http://evil.example")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body, b"Disallowed CORS origin");
    assert!(!h.contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN));

    // simple requests
    let with_origin = |o: &str| {
        Request::get("/api/media/1/converted")
            .header(header::ORIGIN, o)
            .body(Body::empty())
            .unwrap()
    };
    let (_, h, _) = f.send(with_origin("http://localhost:5173")).await;
    assert_eq!(
        h[header::ACCESS_CONTROL_ALLOW_ORIGIN],
        "http://localhost:5173"
    );
    assert_eq!(h[header::ACCESS_CONTROL_ALLOW_CREDENTIALS], "true");
    assert_eq!(h[header::VARY], "Origin");
    let (_, h, _) = f.send(with_origin("http://evil.example")).await;
    assert!(!h.contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN));
    assert_eq!(h[header::ACCESS_CONTROL_ALLOW_CREDENTIALS], "true");
    let (_, h, _) = f.get("/api/media/1/converted").await;
    assert_eq!(h[header::VARY], "Origin");
    assert!(!h.contains_key(header::ACCESS_CONTROL_ALLOW_CREDENTIALS));
    // OPTIONS without Origin is an ordinary request: 405
    let (status, _, _) = f
        .send(
            Request::builder()
                .method("OPTIONS")
                .uri("/api/media/1/stream")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
}

#[tokio::test(flavor = "multi_thread")]
async fn presentation_guard_after_routing() {
    let f = fixture().await;
    f.set_presentation(true);
    let guarded: Router = Router::new()
        .route(
            "/w/{id}",
            omoide_server::app::guarded(
                post(|| async { "written" }).get(|| async { "read" }),
                &f.state,
            ),
        )
        .with_state(f.state.clone());
    let call = |method: &str, uri: &str| {
        guarded.clone().oneshot(
            Request::builder()
                .method(method)
                .uri(uri)
                .body(Body::empty())
                .unwrap(),
        )
    };
    let r = call("POST", "/w/1").await.unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
    let body = r.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(
        json_of(&body),
        json!({"detail": "Not allowed in presentation mode."})
    );
    assert_eq!(call("GET", "/w/1").await.unwrap().status(), StatusCode::OK);
    // a method the route lacks is 405 before the guard, as in FastAPI
    assert_eq!(
        call("DELETE", "/w/1").await.unwrap().status(),
        StatusCode::METHOD_NOT_ALLOWED
    );
    // reads and the app's 405s are unaffected
    let (status, _, _) = f.get("/api/media/1/converted").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, body) = f
        .send(Request::post("/api/nope").body(Body::empty()).unwrap())
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(json_of(&body), json!({"detail": "Not Found"}));
    f.set_presentation(false);
    assert_eq!(call("POST", "/w/1").await.unwrap().status(), StatusCode::OK);
}

#[tokio::test(flavor = "multi_thread")]
async fn thumbnails_with_ranges_and_traversal_check() {
    let f = fixture().await;
    let (status, h, body) = f.get("/thumbnails/media/0/1.jpg").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(h[header::CONTENT_TYPE], "image/jpeg");
    assert_eq!(h[header::ACCEPT_RANGES], "bytes");
    assert_eq!(body, b"0123456789");
    let (status, h, body) = f
        .send(
            Request::get("/thumbnails/media/0/1.jpg")
                .header(header::RANGE, "bytes=2-4")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(h[header::CONTENT_RANGE], "bytes 2-4/10");
    assert_eq!(body, b"234");
    for uri in [
        "/thumbnails/nope.jpg",
        "/thumbnails/",
        "/thumbnails/media",
        "/thumbnails/..%2F..%2F..%2Foutside%2Fsecret.txt",
        "/thumbnails/%2E%2E/%2E%2E/%2E%2E/outside/secret.txt",
    ] {
        let (status, _, body) = f.get(uri).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
        assert_eq!(json_of(&body), json!({"detail": "File not found"}));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn originals_inside_media_dirs_or_known() {
    let f = fixture().await;
    // relative to a media dir
    let (status, h, body) = f.get("/originals/a.jpg").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(h[header::CONTENT_TYPE], "image/jpeg");
    assert_eq!(h[header::ACCEPT_RANGES], "bytes");
    assert_eq!(body, b"jpegbytes");
    // absolute, inside a media dir
    let abs = f.path("media/a.jpg");
    let uri = format!("/originals/{}", abs.to_string_lossy().replace('\\', "/"));
    assert_eq!(f.get(&uri).await.0, StatusCode::OK);
    // outside: only a known media path
    let moved = f.path("outside/moved.jpg");
    let uri = format!("/originals/{}", moved.to_string_lossy().replace('\\', "/"));
    let (status, _, body) = f.get(&uri).await;
    assert_eq!(
        (status, body.as_slice()),
        (StatusCode::OK, b"moved".as_slice())
    );
    let secret = f.path("outside/secret.txt");
    let uri = format!("/originals/{}", secret.to_string_lossy().replace('\\', "/"));
    let (status, _, body) = f.get(&uri).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(json_of(&body), json!({"detail": "File not found"}));
    assert_eq!(
        f.get("/originals/..%2Foutside%2Fsecret.txt").await.0,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn static_mount() {
    let f = fixture().await;
    let (status, h, body) = f.get("/static/assets/app.js").await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        h[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .contains("javascript")
    );
    assert_eq!(body, b"console.log(1)");
    let (status, _, body) = f.get("/static/nope.js").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(json_of(&body), json!({"detail": "Not Found"}));
    // a directory serves its index.html (html=True)
    let (status, _, body) = f.get("/static/").await;
    assert_eq!(status, StatusCode::OK);
    assert!(String::from_utf8(body).unwrap().starts_with("<html>"));
}

#[tokio::test(flavor = "multi_thread")]
async fn static_mount_negotiates_precompressed_brotli() {
    let f = fixture().await;
    // Valid Brotli representation of the fixture JS; no runtime compressor needed.
    let compressed: &[u8] = &[
        139, 6, 128, 99, 111, 110, 115, 111, 108, 101, 46, 108, 111, 103, 40, 49, 41, 3,
    ];
    std::fs::write(f.path("web/assets/app.js.br"), compressed).unwrap();
    let (status, headers, body) = f
        .send(
            Request::get("/static/assets/app.js")
                .header(header::ACCEPT_ENCODING, "gzip, br")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_ENCODING], "br");
    assert!(
        headers[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .contains("javascript")
    );
    assert_eq!(body, compressed);
    for accept in ["identity", "br;q=0", "gzip"] {
        let (status, headers, body) = f
            .send(
                Request::get("/static/assets/app.js")
                    .header(header::ACCEPT_ENCODING, accept)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert!(!headers.contains_key(header::CONTENT_ENCODING));
        assert_eq!(body, b"console.log(1)");
    }
}
