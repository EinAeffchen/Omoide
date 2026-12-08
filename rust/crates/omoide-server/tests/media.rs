//! P4-3: the `/api/media` routes on a small library (the contract tool
//! checks them against the Python recordings; these pin the edge cases).
//!
//! `cargo test -p omoide-server --features load-dynamic`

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
use serde_json::{Value, json};
use tower::ServiceExt;

struct Fixture {
    _dir: tempfile::TempDir,
    state: Arc<AppState>,
}

type Reply = (StatusCode, axum::http::HeaderMap, Value);

impl Fixture {
    fn app(&self) -> Router {
        router_with_cors(self.state.clone(), Cors::new(Vec::new()))
    }

    async fn send(&self, req: Request<Body>) -> Reply {
        let r = self.app().oneshot(req).await.unwrap();
        let (parts, body) = r.into_parts();
        let bytes = body.collect().await.unwrap().to_bytes();
        let value = serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::from(String::from_utf8_lossy(&bytes).into_owned()));
        (parts.status, parts.headers, value)
    }

    async fn get(&self, uri: &str) -> Reply {
        self.send(Request::get(uri).body(Body::empty()).unwrap())
            .await
    }

    async fn json(&self, method: &str, uri: &str, body: Value) -> Reply {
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

    async fn delete(&self, uri: &str) -> Reply {
        self.send(Request::delete(uri).body(Body::empty()).unwrap())
            .await
    }

    fn set_location_writes(&self, on: bool) {
        let mut s = (*self.state.settings()).clone();
        s.general.write_location_to_files = on;
        self.state.set_settings(s);
    }

    async fn exec(&self, sql: &str) {
        sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
            .execute(&self.state.pool())
            .await
            .unwrap();
    }
}

async fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("data")).unwrap();
    let mut settings = AppSettings::default();
    settings.general.data_dir = root.join("data");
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

fn ids(page: &Value) -> Vec<i64> {
    page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_i64().unwrap())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn lists_page_with_cursors() {
    let f = fixture().await;
    let (status, _, page) = f.get("/api/media/?limit=2").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ids(&page), [4, 2]); // newest capture first
    let first = &page["items"][1];
    assert_eq!(first["created_at"], "2026-01-03T10:00:00");
    assert_eq!(first["inserted_at"], "2026-02-02T00:00:00.500000Z");
    let cursor = page["next_cursor"].as_str().unwrap().to_string();
    let (_, _, next) = f.get(&format!("/api/media/?limit=2&cursor={cursor}")).await;
    assert_eq!(ids(&next), [3, 1]);
    let (_, _, last) = f
        .get(&format!(
            "/api/media/?limit=2&cursor={}",
            next["next_cursor"].as_str().unwrap()
        ))
        .await;
    assert_eq!(ids(&last), Vec::<i64>::new());
    assert_eq!(last["next_cursor"], Value::Null);

    // a cursor of another order, a broken one, a bad sort and limit
    let (status, _, body) = f
        .get(&format!("/api/media/?sort=latest&cursor={cursor}"))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["detail"], "Cursor does not match the requested sort");
    let (status, _, body) = f.get("/api/media/?cursor=xyz").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["detail"], "Invalid cursor format");
    let (status, _, body) = f.get("/api/media/?sort=oldest&limit=0").await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["detail"][0]["type"], "literal_error");
    assert_eq!(body["detail"][1]["ctx"], json!({"ge": 1}));

    // filters
    assert_eq!(ids(&f.get("/api/media/?tags=spring").await.2), [2]);
    assert_eq!(ids(&f.get("/api/media/?person_id=5").await.2), [2]);
    assert_eq!(ids(&f.get("/api/media/?camera_make=SONY").await.2), [1]);
    assert_eq!(ids(&f.get("/api/media/?folder=D:/lib/b").await.2), [3]);
    assert_eq!(
        ids(&f.get("/api/media/?folder=D:/lib&recursive=false").await.2),
        [4]
    );
    let (status, _, body) = f.get("/api/media/?folder=D:/lib/../x").await;
    assert_eq!(
        (status, body["detail"].clone()),
        (StatusCode::BAD_REQUEST, json!("Invalid folder path"))
    );
    assert_eq!(ids(&f.get("/api/media/videos").await.2), [4]);
    assert_eq!(
        ids(&f.get("/api/media/images?sort=latest").await.2),
        [3, 2, 1]
    );
    let (_, _, locations) = f
        .get("/api/media/locations?north=40&south=30&east=140&west=130")
        .await;
    assert_eq!(
        locations,
        json!([{"id": 1, "latitude": 35.5, "longitude": 139.5, "thumbnail": "media/0/1.jpg"}])
    );
    let (_, _, missing) = f.get("/api/media/missing-geo?folder=D:\\lib\\a").await;
    assert_eq!(ids(&missing), [2]);
    assert_eq!(missing["items"][0]["write_block_reason"], Value::Null);
    // with file writes on, each listed file says why it can't be written
    f.set_location_writes(true);
    let (_, _, missing) = f.get("/api/media/missing-geo?folder=D:/lib/a").await;
    let reason = missing["items"][0]["write_block_reason"].as_str().unwrap();
    assert!(
        reason.starts_with("Media path '")
            && reason.ends_with("2.jpg' is not inside any currently configured media directory."),
        "{reason}"
    );
    let (_, _, folders) = f.get("/api/media/missing-geo/folders").await;
    assert_eq!(folders["write_to_files"], true);
    assert_eq!(folders["folders"][0]["write_status"], "blocked");
}

#[tokio::test(flavor = "multi_thread")]
async fn folders_browse_the_stored_paths() {
    let f = fixture().await;
    let (_, _, root) = f.get("/api/media/folders?preview_limit=1").await;
    assert_eq!(root["folders"][0]["name"], "D:");
    assert_eq!(root["folders"][0]["media_count"], 4);
    assert_eq!(root["folders"][0]["previews"][0]["id"], 4);
    let (_, _, lib) = f.get("/api/media/folders?parent=D:\\lib").await;
    assert_eq!(lib["direct_media_count"], 1);
    assert_eq!(lib["parent_path"], "D:");
    let names: Vec<_> = lib["folders"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["path"].clone(),
                e["media_count"].clone(),
                e["subfolder_count"].clone(),
            )
        })
        .collect();
    assert_eq!(
        names,
        [
            (json!("D:/lib/a"), json!(2), json!(0)),
            (json!("D:/lib/b"), json!(1), json!(1))
        ]
    );
    assert_eq!(
        lib["breadcrumbs"],
        json!([{"name": "D:", "path": "D:"}, {"name": "lib", "path": "D:/lib"}])
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn detail_favorite_and_delete() {
    let f = fixture().await;
    let (status, _, detail) = f.get("/api/media/2").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        detail["media"]["tags"],
        json!([{"id": 7, "name": "spring"}])
    );
    assert_eq!(detail["media"]["faces"].as_array().unwrap().len(), 2);
    assert_eq!(detail["persons"][0]["name"], "Ann");
    assert_eq!(detail["persons"][0]["profile_face"]["id"], 11);
    assert_eq!(detail["orphans"][0]["bbox"], json!([5, 6, 7, 8]));
    assert_eq!(detail["faces"], json!([]));
    assert_eq!(f.get("/api/media/99").await.0, StatusCode::NOT_FOUND);
    assert_eq!(
        f.get("/api/media/x").await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );

    // body validation like pydantic: lax bools, missing body
    let (status, _, media) = f
        .json(
            "PATCH",
            "/api/media/2/favorite",
            json!({"is_favorite": "yes"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (media["is_favorite"].clone(), media["rating"].clone()),
        (json!(true), json!(1))
    );
    let (status, _, body) = f.json("PATCH", "/api/media/2/favorite", json!({})).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["detail"][0]["loc"], json!(["body", "is_favorite"]));
    assert_eq!(ids(&f.get("/api/media/favorites").await.2), [2]);

    // writing into the file needs a writable media dir
    f.set_location_writes(true);
    let (status, _, _) = f
        .json(
            "PATCH",
            "/api/media/3/geolocation",
            json!({"latitude": 1.5, "longitude": 2}),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    f.set_location_writes(false);
    // a location without an EXIF row creates one
    let (status, _, _) = f
        .json(
            "PATCH",
            "/api/media/3/geolocation",
            json!({"latitude": 1.5, "longitude": "2"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (_, _, exif) = f.get("/api/media/3/processors/exif").await;
    assert_eq!(
        (exif["lat"].clone(), exif["lon"].clone()),
        (json!(1.5), json!(2.0))
    );
    assert_eq!(exif["location_set_manually"], true);
    assert_eq!(f.get("/api/media/3/processors/blur").await.2, json!({}));
    let (status, _, body) = f.get("/api/media/3/processors/nope").await;
    assert_eq!(
        (status, body["detail"].clone()),
        (StatusCode::NOT_FOUND, json!("Processor nope not found"))
    );

    // FastAPI's 204 carries a JSON content type
    let (status, headers, _) = f.delete("/api/media/2").await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(headers[header::CONTENT_TYPE], "application/json");
    assert_eq!(f.get("/api/media/2").await.0, StatusCode::NOT_FOUND);
    assert_eq!(f.delete("/api/media/2").await.0, StatusCode::NOT_FOUND);
    // the file route checks the media dir first (read-only here)
    let (status, _, body) = f.delete("/api/media/1/file").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(
        body["detail"].as_str().unwrap().contains("not inside any"),
        "{body}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn scenes_and_the_vtt_track() {
    let f = fixture().await;
    let (status, _, body) = f
        .json("POST", "/api/media/1/scenes", json!({"start_time": 0}))
        .await;
    assert_eq!(
        (status, body["detail"].clone()),
        (StatusCode::BAD_REQUEST, json!("Not a video"))
    );
    // no video file: the scene is stored without a thumbnail; the
    // processing task is recorded but not run (contract header)
    let (status, _, scene) = f
        .json(
            "POST",
            "/api/media/4/scenes",
            json!({"start_time": 2.5, "description": "x"}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(scene["end_time"], 12.5);
    assert_eq!(scene["thumbnail_path"], Value::Null);
    let task: (String,) =
        sqlx::query_as("SELECT status FROM processingtask WHERE task_type = 'process_media'")
            .fetch_one(&f.state.pool())
            .await
            .unwrap();
    assert_eq!(task.0, "pending");
    let (status, _, body) = f
        .json(
            "POST",
            "/api/media/4/scenes",
            json!({"start_time": 1.0, "end_time": 1.0}),
        )
        .await;
    assert_eq!(
        (status, body["detail"].clone()),
        (
            StatusCode::BAD_REQUEST,
            json!("start_time must be less than end_time")
        )
    );
    // the next scene's start ends an open scene
    let (_, _, early) = f
        .json("POST", "/api/media/4/scenes", json!({"start_time": 1.0}))
        .await;
    assert_eq!(early["end_time"], 2.5);

    let (_, _, scenes) = f.get("/api/media/4/scenes").await;
    assert_eq!(scenes.as_array().unwrap().len(), 2);
    assert_eq!(scenes[0]["start_time"], 1.0);
    let (status, headers, vtt) = f.get("/api/media/4/scenes.vtt").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "text/vtt; charset=utf-8");
    assert_eq!(
        vtt,
        "WEBVTT\n\n00:00:01.000 --> 00:00:02.500\n/thumbnails/\n\n\
         00:00:02.500 --> 00:00:12.500\n/thumbnails/\n"
    );
    assert_eq!(f.get("/api/media/1/scenes.vtt").await.2, "WEBVTT\n\n");
    let id = scenes[0]["id"].as_i64().unwrap();
    assert_eq!(
        f.delete(&format!("/api/media/4/scenes/{id}")).await.0,
        StatusCode::NO_CONTENT
    );
    let (status, _, body) = f.delete(&format!("/api/media/4/scenes/{id}")).await;
    assert_eq!(
        (status, body["detail"].clone()),
        (StatusCode::NOT_FOUND, json!("Scene not found"))
    );
}
