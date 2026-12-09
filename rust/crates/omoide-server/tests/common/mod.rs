//! The test library shared by the route tests: three photos in two folders
//! and a video, one tag, one person with a face (P4-3).
#![allow(dead_code)] // each test crate uses a part

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use omoide_config::{AppSettings, MediaDirectory, RuntimeEnv};
use omoide_server::AppState;
use omoide_server::app::router_with_cors;
use omoide_server::cors::Cors;
use omoide_server::launch::CONTRACT_TASKS_HEADER;
use serde_json::Value;
use tower::ServiceExt;

pub struct Fixture {
    _dir: tempfile::TempDir,
    pub state: Arc<AppState>,
}

pub type Reply = (StatusCode, axum::http::HeaderMap, Value);

impl Fixture {
    pub fn app(&self) -> Router {
        router_with_cors(self.state.clone(), Cors::new(Vec::new()))
    }

    pub async fn send(&self, req: Request<Body>) -> Reply {
        let r = self.app().oneshot(req).await.unwrap();
        let (parts, body) = r.into_parts();
        let bytes = body.collect().await.unwrap().to_bytes();
        let value = serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::from(String::from_utf8_lossy(&bytes).into_owned()));
        (parts.status, parts.headers, value)
    }

    pub async fn get(&self, uri: &str) -> Reply {
        self.send(Request::get(uri).body(Body::empty()).unwrap())
            .await
    }

    pub async fn json(&self, method: &str, uri: &str, body: Value) -> Reply {
        self.send(
            Request::builder()
                .method(method)
                .uri(uri)
                .header(header::CONTENT_TYPE, "application/json")
                .header(CONTRACT_TASKS_HEADER, "skip")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
    }

    pub async fn delete(&self, uri: &str) -> Reply {
        self.send(Request::delete(uri).body(Body::empty()).unwrap())
            .await
    }

    pub fn set_location_writes(&self, on: bool) {
        let mut s = (*self.state.settings()).clone();
        s.general.write_location_to_files = on;
        self.state.set_settings(s);
    }

    pub async fn exec(&self, sql: &str) {
        sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
            .execute(&self.state.pool())
            .await
            .unwrap();
    }
}

pub async fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("data")).unwrap();
    let mut settings = AppSettings::default();
    settings.general.data_dir = root.join("data");
    // models (a search falling back to CLIP downloads one) stay in the temp dir
    settings.general.config_dir = root.join("config");
    settings.general.media_dirs = vec![MediaDirectory {
        path: root.join("lib"),
        read_only: true,
    }];
    // Locations go to the database only, unless a test turns writes on.
    settings.general.write_location_to_files = false;
    std::fs::create_dir_all(settings.general.database_path().parent().unwrap()).unwrap();
    let pool = omoide_db::connect(&settings.general.database_path())
        .await
        .unwrap();
    omoide_db::prepare_database(&pool, 512).await.unwrap();
    let state = AppState::new(
        RuntimeEnv::isolated(root.join("config")),
        settings,
        pool,
        tokio::runtime::Handle::current(),
    );
    state.set_contract_mode(true);
    let f = Fixture { _dir: dir, state };
    // Three photos in two folders and one video; inserted_at is UTC.
    for (id, path, created, inserted, duration) in [
        (
            1,
            "D:\\lib\\a\\1.jpg",
            "2026-01-01 10:00:00.000000",
            "2026-02-01 00:00:00.000000",
            "NULL",
        ),
        (
            2,
            "D:\\lib\\a\\2.jpg",
            "2026-01-03 10:00:00.000000",
            "2026-02-02 00:00:00.500000",
            "NULL",
        ),
        (
            3,
            "D:\\lib\\b\\c\\3.jpg",
            "2026-01-02 10:00:00.000000",
            "2026-02-03 00:00:00.000000",
            "NULL",
        ),
        (
            4,
            "D:\\lib\\v.mp4",
            "2026-01-04 10:00:00.000000",
            "2026-02-04 00:00:00.000000",
            "12.5",
        ),
    ] {
        f.exec(&format!(
            "INSERT INTO media (id, path, filename, size, inserted_at, created_at, views, \
             is_favorite, faces_extracted, embeddings_created, ran_auto_tagging, \
             extracted_scenes, missing_confirmed, duration, thumbnail_path) VALUES ({id}, '{path}', \
             '{id}.jpg', 10, '{inserted}', '{created}', 0, 0, 1, 1, 1, 1, 0, {duration}, \
             'media/0/{id}.jpg')"
        ))
        .await;
    }
    f.exec("INSERT INTO tag (id, name) VALUES (7, 'spring')")
        .await;
    f.exec("INSERT INTO mediataglink (media_id, tag_id) VALUES (2, 7)")
        .await;
    f.exec("INSERT INTO person (id, name, views, is_favorite, appearance_count) VALUES (5, 'Ann', 0, 0, 1)")
        .await;
    f.exec(
        "INSERT INTO face (id, media_id, person_id, thumbnail_path, bbox) VALUES \
         (11, 2, 5, 'faces/11.jpg', '[1, 2, 3, 4]'), (12, 2, NULL, 'faces/12.jpg', '[5, 6, 7, 8]')",
    )
    .await;
    f.exec("UPDATE person SET profile_face_id = 11 WHERE id = 5")
        .await;
    f.exec("INSERT INTO exifdata (media_id, lat, lon, location_set_manually, extracted, make) VALUES (1, 35.5, 139.5, 0, 1, 'SONY')")
        .await;
    f
}

pub fn ids(page: &Value) -> Vec<i64> {
    page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_i64().unwrap())
        .collect()
}
