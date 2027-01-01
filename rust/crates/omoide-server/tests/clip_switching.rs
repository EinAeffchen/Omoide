use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use omoide_config::{AppSettings, ClipModel, MediaDirectory, RuntimeEnv};
use omoide_db::clip_index::{self, Index};
use omoide_db::repo::{embeddings, tasks};
use omoide_server::AppState;
use serde_json::{Value, json};
use tower::ServiceExt;

struct Profile {
    _dir: tempfile::TempDir,
    state: Arc<AppState>,
}

impl Profile {
    async fn new(cache: Option<PathBuf>) -> Self {
        Self::with_search(cache, Some(0.0)).await
    }

    async fn with_search(cache: Option<PathBuf>, cutoff: Option<f64>) -> Self {
        let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../out");
        std::fs::create_dir_all(&out).unwrap();
        let dir = tempfile::Builder::new()
            .prefix("clip-api-")
            .tempdir_in(out)
            .unwrap();
        let mut settings = AppSettings::default();
        settings.general.data_dir = dir.path().to_owned();
        settings.general.config_dir = cache.unwrap_or_else(|| dir.path().join("config"));
        settings.general.media_dirs = vec![MediaDirectory {
            path: dir.path().join("media"),
            read_only: false,
        }];
        for model in ClipModel::ALL {
            settings.ai.set_search_override(model, cutoff);
        }
        settings.ai.min_similarity_dist = 0.0;
        settings.processors.prefer_gpu = false;
        let pool = omoide_db::connect(&settings.general.database_path())
            .await
            .unwrap();
        omoide_db::prepare_database(&pool, 512).await.unwrap();
        let state = AppState::new(
            RuntimeEnv::isolated(dir.path()),
            settings,
            pool,
            tokio::runtime::Handle::current(),
        );
        Self { _dir: dir, state }
    }

    async fn initialize(&self) {
        clip_index::initialize(&self.state.pool(), ClipModel::default())
            .await
            .unwrap();
    }

    async fn request(
        &self,
        method: &str,
        uri: &str,
        content_type: &str,
        bytes: Vec<u8>,
    ) -> (StatusCode, Value) {
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::CONTENT_TYPE, content_type)
            .header("x-omoide-contract-tasks", "skip")
            .body(Body::from(bytes))
            .unwrap();
        let app = omoide_server::app::router_with_cors(
            self.state.clone(),
            omoide_server::cors::Cors::new(Vec::new()),
        );
        let response = app.oneshot(req).await.unwrap();
        let status = response.status();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let value =
            serde_json::from_slice(&body).unwrap_or_else(|_| json!(String::from_utf8_lossy(&body)));
        (status, value)
    }

    async fn json(&self, method: &str, uri: &str, value: Value) -> (StatusCode, Value) {
        self.request(
            method,
            uri,
            "application/json",
            value.to_string().into_bytes(),
        )
        .await
    }

    async fn model(
        &self,
        model: ClipModel,
        identify_legacy: bool,
        free_previous: bool,
    ) -> (StatusCode, Value) {
        self.json("POST", "/api/config/clip", json!({
            "model": model, "profile": self.state.settings().general.data_dir, "confirmed": true,
            "identify_legacy": identify_legacy, "free_previous": free_previous,
        })).await
    }

    async fn task(&self, id: &str, expected: &str) {
        let pool = self.state.pool();
        for _ in 0..600 {
            let (_, task) = self
                .json("GET", &format!("/api/tasks/{id}"), Value::Null)
                .await;
            if task["status"] == expected {
                return;
            }
            if matches!(
                task["status"].as_str(),
                Some("completed" | "failed" | "cancelled")
            ) {
                let (_, failures) = self
                    .json("GET", &format!("/api/tasks/{id}/failures"), Value::Null)
                    .await;
                panic!("expected {expected}, got {task}; errors {failures}");
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        panic!(
            "task {id} timed out in {:?}",
            tasks::status(&mut pool.acquire().await.unwrap(), id).await
        );
    }

    async fn media(&self, id: i64, path: &Path, duration: Option<f64>) {
        sqlx::query(
            "INSERT INTO media(id,path,filename,duration,size,views,inserted_at,created_at,
             faces_extracted,embeddings_created,ran_auto_tagging,extracted_scenes,is_favorite)
             VALUES(?,?,?,?,1,0,'2026-01-01','2026-01-01',1,0,1,1,1)",
        )
        .bind(id)
        .bind(path.to_string_lossy().as_ref())
        .bind(path.file_name().unwrap().to_string_lossy().as_ref())
        .bind(duration)
        .execute(&self.state.pool())
        .await
        .unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn recovery_requires_confirmation_and_cancel_keeps_the_active_index() {
    let f = Profile::new(None).await;
    let original = ClipModel::default();
    let pool = f.state.pool();
    f.media(1, Path::new("original.jpg"), None).await;
    embeddings::put_media_embedding(
        &mut pool.acquire().await.unwrap(),
        Index::legacy(original),
        1,
        &[0.1; 512],
    )
    .await
    .unwrap();
    f.initialize().await;
    assert_eq!(
        f.json("GET", "/api/search/combined?query=mountain", Value::Null)
            .await
            .0,
        StatusCode::CONFLICT
    );
    let (_, catalog) = f.json("GET", "/api/config/clip", Value::Null).await;
    assert_eq!(
        catalog["legacy"]["suggested"],
        json!({"model": original, "reason": "configured"})
    );
    assert_eq!(
        f.model(ClipModel::VitL14, true, false).await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        f.model(original, true, false).await.1["active"],
        json!(original)
    );
    f.state.set_contract_mode(true);
    let (status, body) = f.model(ClipModel::VitL14, false, true).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let task = body["task_id"].as_str().unwrap();
    assert_eq!(
        f.json("POST", &format!("/api/tasks/{task}/pause"), Value::Null)
            .await
            .1["status"],
        "paused"
    );
    assert_eq!(
        f.json("POST", &format!("/api/tasks/{task}/resume"), Value::Null)
            .await
            .1["status"],
        "pending"
    );
    assert_eq!(
        f.json("POST", &format!("/api/tasks/{task}/cancel"), Value::Null)
            .await
            .1["status"],
        "cancelled"
    );
    let (_, catalog) = f.json("GET", "/api/config/clip", Value::Null).await;
    assert_eq!(catalog["active"], json!(original));
    assert_eq!(catalog["pending"]["status"], "cancelled");
    pool.close().await;
}

/// A cached export that loads but cannot embed, for builds with no file to read.
fn stub_export(model: ClipModel, models_dir: &Path) {
    // ONNX: one Identity node from `x` to `y`, both float[1].
    let onnx: &[u8] = b"\x08\x08\x3a\x37\x0a\x10\x0a\x01x\x12\x01y\x22\x08Identity\x12\x01g\
        \x5a\x0f\x0a\x01x\x12\x0a\x0a\x08\x08\x01\x12\x04\x0a\x02\x08\x01\
        \x62\x0f\x0a\x01y\x12\x0a\x0a\x08\x08\x01\x12\x04\x0a\x02\x08\x01\
        \x42\x02\x10\x0d";
    let config = json!({"embed_dim": model.embedding_size()}).to_string();
    let files: [(&str, &[u8]); 6] = [
        ("config.json", config.as_bytes()),
        ("visual/model.onnx", onnx),
        (
            "visual/preprocess_cfg.json",
            br#"{"size":[1,1],"mean":[0,0,0],"std":[1,1,1]}"#,
        ),
        ("textual/model.onnx", onnx),
        (
            "textual/tokenizer.json",
            br#"{"model":{"type":"WordLevel","vocab":{},"unk_token":""},"added_tokens":[]}"#,
        ),
        ("textual/tokenizer_config.json", b"{}"),
    ];
    let dir = omoide_ml::clip::index_model_dir(model, models_dir);
    let mut sizes = serde_json::Map::new();
    for (name, bytes) in files {
        std::fs::create_dir_all(dir.join(name).parent().unwrap()).unwrap();
        std::fs::write(dir.join(name), bytes).unwrap();
        sizes.insert(name.into(), json!(bytes.len()));
    }
    // With every listed file at its size, nothing is downloaded.
    std::fs::write(dir.join(".complete"), Value::Object(sizes).to_string()).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn build_marks_a_deleted_file_missing_only_if_its_media_folder_has_files() {
    let f = Profile::new(None).await;
    f.initialize().await;
    let model = ClipModel::VitB32;
    stub_export(model, &f.state.settings().general.models_dir());
    let folder = f._dir.path().join("media");
    std::fs::create_dir_all(folder.join("videos")).unwrap();
    std::fs::write(folder.join("videos/kept.mp4"), b"mp4").unwrap();
    let folder = folder.join("photos");
    std::fs::create_dir(&folder).unwrap();
    f.media(1, &folder.join("deleted.jpg"), None).await;
    let missing = || async {
        sqlx::query_scalar::<_, bool>("SELECT missing_since IS NOT NULL FROM media WHERE id=1")
            .fetch_one(&f.state.pool())
            .await
            .unwrap()
    };

    // An empty mount point below the media folder, like an unmounted drive.
    let (_, job) = f.model(model, false, false).await;
    let failed = job["task_id"].as_str().unwrap();
    f.task(failed, "failed").await;
    let (_, errors) = f
        .json("GET", &format!("/api/tasks/{failed}/failures"), Value::Null)
        .await;
    assert!(
        errors[0]["path"].as_str().unwrap().ends_with("deleted.jpg"),
        "{errors}"
    );
    assert!(!missing().await);
    let (_, catalog) = f.json("GET", "/api/config/clip", Value::Null).await;
    assert_eq!(catalog["active"], json!(ClipModel::default()));

    std::fs::write(folder.join("other.jpg"), b"jpeg").unwrap();
    let (_, job) = f.model(model, false, false).await;
    f.task(job["task_id"].as_str().unwrap(), "completed").await;
    assert!(missing().await);
    let (_, catalog) = f.json("GET", "/api/config/clip", Value::Null).await;
    assert_eq!(catalog["active"], json!(model));
    f.state.pool().close().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires a cached default CLIP export and ONNX Runtime"]
async fn person_and_global_search_use_the_same_l2_cutoff() {
    let cache = PathBuf::from(std::env::var_os("OMOIDE_CLIP_TEST_CACHE").unwrap());
    let f = Profile::with_search(Some(cache), None).await;
    f.initialize().await;
    let pool = f.state.pool();
    let model = ClipModel::default();
    let index = clip_index::active(&mut pool.acquire().await.unwrap(), model)
        .await
        .unwrap()
        .unwrap()
        .0;
    let clip = omoide_ml::clip::get_index_encoder(
        model,
        &f.state.settings().general.models_dir(),
        false,
        true,
    )
    .unwrap();
    let text = clip.encode_texts(&["mountain"]).unwrap();
    let q = text.row(0);
    // A perpendicular unit vector and a 0.20 cosine match straddle Base's
    // 0.155 minimum. Both would pass a cosine-distance comparison with 1.30.
    let mut perpendicular = q.to_vec();
    for pair in perpendicular.as_chunks_mut::<2>().0 {
        (pair[0], pair[1]) = (-pair[1], pair[0]);
    }
    for (id, score) in [(1, 0.20_f32), (2, 0.0)] {
        let v: Vec<_> = q
            .iter()
            .zip(&perpendicular)
            .map(|(a, b)| score * a + (1.0 - score * score).sqrt() * b)
            .collect();
        f.media(id, Path::new(&format!("sample-{id}.mp4")), Some(1.0))
            .await;
        let mut c = pool.acquire().await.unwrap();
        embeddings::put_media_embedding(&mut c, index, id, &v)
            .await
            .unwrap();
        embeddings::put_scene_embedding(&mut c, index, id, id, &v)
            .await
            .unwrap();
    }
    sqlx::raw_sql(
        "INSERT INTO scene(id,media_id,start_time,end_time) VALUES(1,1,0,1),(2,2,0,1);
        INSERT INTO person(id,name,views,is_favorite,appearance_count) VALUES(4,'Ann',0,0,2);
        INSERT INTO face(id,media_id,person_id,thumbnail_path,bbox)
        VALUES(5,1,4,'face.jpg','[0,0,20,20]'),(6,2,4,'face2.jpg','[0,0,20,20]');",
    )
    .execute(&pool)
    .await
    .unwrap();
    for query in ["mountain", "Ann+mountain"] {
        for order in ["date", "relevance"] {
            let (status, page) = f
                .json(
                    "GET",
                    &format!("/api/search/combined?query={query}&order_by={order}"),
                    Value::Null,
                )
                .await;
            assert_eq!(status, StatusCode::OK, "{page}");
            assert_eq!(page["media"].as_array().unwrap().len(), 1, "{page}");
            assert_eq!(page["media"][0]["id"], 1);
            assert_eq!(
                page["persons"].as_array().unwrap().len(),
                usize::from(query.contains("Ann"))
            );
        }
        let (status, page) = f
            .json(
                "GET",
                &format!("/api/search/scenes?query={query}"),
                Value::Null,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{page}");
        assert_eq!(page["items"].as_array().unwrap().len(), 1, "{page}");
        let distance = page["items"][0]["distance"].as_f64().unwrap();
        assert!((distance - 1.6_f64.sqrt()).abs() < 0.001);
    }
    // Equal scores must page deterministically. A missing EXIF row or a
    // stronger match from another camera must not consume a filtered slot.
    for id in 3..=5 {
        f.media(id, Path::new(&format!("sample-{id}.mp4")), Some(1.0))
            .await;
        let mut c = pool.acquire().await.unwrap();
        embeddings::put_media_embedding(&mut c, index, id, &q.to_vec())
            .await
            .unwrap();
        embeddings::put_scene_embedding(&mut c, index, id, id, &q.to_vec())
            .await
            .unwrap();
    }
    sqlx::raw_sql("UPDATE media SET width=2000,height=1500,size=12345,inserted_at='2026-01-01 00:00:00.000000';
        INSERT INTO scene(id,media_id,start_time,end_time) VALUES (3,3,0,1),(4,4,0,1),(5,5,0,1);
        INSERT INTO personmedialink(person_id,media_id,created_at) VALUES(4,3,'2026-01-01'),(4,4,'2026-01-01'),(4,5,'2026-01-01');
        INSERT INTO person(id,name,views,is_favorite,appearance_count) VALUES(8,'Beth',0,0,1);
        INSERT INTO personmedialink(person_id,media_id,created_at) VALUES(8,3,'2026-01-01');
        INSERT INTO exifdata(media_id,make,model,extracted,location_set_manually) VALUES
        (1,'Apple','iPhone 13',1,0),(3,'Apple','iPhone 15 Pro',1,0),(4,'Canon','EOS',1,0);")
        .execute(&pool).await.unwrap();
    for query in ["mountain", "Ann+mountain"] {
        for (route, order, items, id) in [
            ("combined", "relevance", "media", "id"),
            ("combined", "date", "media", "id"),
            ("scenes", "relevance", "items", "scene_id"),
        ] {
            let url = format!(
                "/api/search/{route}?query={query}&order_by={order}&camera_model=iphone&min_pixels=3000000&max_bytes=12345&limit=1"
            );
            let (status, first) = f.json("GET", &url, Value::Null).await;
            assert_eq!(status, StatusCode::OK, "{first}");
            assert_eq!(first[items][0][id], 3, "{first}");
            let (_, included) = f
                .json(
                    "GET",
                    &format!("{url}&include_person_ids=4&include_person_ids=8"),
                    Value::Null,
                )
                .await;
            assert_eq!(included[items][0][id], 3, "{included}");
            assert!(included["next_cursor"].is_null());
            let (_, excluded) = f
                .json(
                    "GET",
                    &format!("{url}&include_person_ids=4&exclude_person_ids=8"),
                    Value::Null,
                )
                .await;
            assert_eq!(excluded[items][0][id], 1, "{excluded}");
            assert!(excluded["next_cursor"].is_null());
            let cursor = first["next_cursor"].as_str().unwrap();
            let (_, next) = f
                .json("GET", &format!("{url}&cursor={cursor}"), Value::Null)
                .await;
            assert_eq!(next[items][0][id], 1, "{next}");
            assert_eq!(next["next_cursor"], Value::Null);
            let (status, _) = f
                .json(
                    "GET",
                    &format!("{url}&cursor={cursor}&min_bytes=2"),
                    Value::Null,
                )
                .await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
        }
    }
    pool.close().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires a cached default CLIP export and ONNX Runtime"]
async fn accepts_large_image_with_cached_clip() {
    let cache = PathBuf::from(std::env::var_os("OMOIDE_CLIP_TEST_CACHE").unwrap());
    let f = Profile::new(Some(cache)).await;
    let upload = large_upload(f._dir.path());
    let (status, results) = f
        .request(
            "POST",
            "/api/search/by-image?limit=2",
            "multipart/form-data; boundary=cliptest",
            upload,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{results}");
    assert_eq!(results, json!([]));
    // release the database so the temporary profile can be removed on Windows
    f.state.pool().close().await;
}

fn large_upload(root: &Path) -> Vec<u8> {
    let upload = root.join("large-upload.bmp");
    image::RgbImage::from_pixel(1080, 1080, image::Rgb([210, 40, 12]))
        .save(&upload)
        .unwrap();
    let upload = std::fs::read(upload).unwrap();
    assert!(upload.len() > 3 * 1024 * 1024);
    let mut body = b"--cliptest\r\nContent-Disposition: form-data; name=\"file\"; filename=\"large-upload.bmp\"\r\nContent-Type: image/bmp\r\n\r\n".to_vec();
    body.extend_from_slice(&upload);
    body.extend_from_slice(b"\r\n--cliptest--\r\n");
    body
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires three public CLIP exports and FFmpeg"]
async fn real_search_across_model_changes() {
    let cache = PathBuf::from(
        std::env::var_os("OMOIDE_CLIP_TEST_CACHE").expect("set OMOIDE_CLIP_TEST_CACHE"),
    );
    let ffmpeg = PathBuf::from(
        std::env::var_os("OMOIDE_CLIP_TEST_FFMPEG").expect("set OMOIDE_CLIP_TEST_FFMPEG"),
    );
    let f = Profile::new(Some(cache)).await;
    f.state.set_ffmpeg(Some(ffmpeg.clone()));
    f.initialize().await;
    let root = f._dir.path();
    let photo = root.join("test-photo.png");
    image::RgbImage::from_pixel(64, 64, image::Rgb([210, 40, 12]))
        .save(&photo)
        .unwrap();
    f.media(1, &photo, None).await;
    let video = root.join("test-video.mp4");
    assert!(
        std::process::Command::new(&ffmpeg)
            .args([
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=blue:s=64x64:d=2",
                "-pix_fmt",
                "yuv420p"
            ])
            .arg(&video)
            .status()
            .unwrap()
            .success()
    );
    f.media(2, &video, Some(2.0)).await;
    sqlx::raw_sql(
        "INSERT INTO scene(id,media_id,start_time,end_time) VALUES(7,2,0,1),(8,2,1,2);
         INSERT INTO person(id,name,views,is_favorite,appearance_count) VALUES(4,'Ann',0,0,1);
         INSERT INTO face(id,media_id,person_id,thumbnail_path,bbox)
         VALUES(5,1,4,'face.jpg','[0, 0, 20, 20]');",
    )
    .execute(&f.state.pool())
    .await
    .unwrap();
    let (status, job) = f
        .json(
            "POST",
            "/api/tasks/run_processor/embedding_extractor?force=true",
            Value::Null,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{job}");
    f.task(job["id"].as_str().unwrap(), "completed").await;

    let upload = large_upload(root);
    let verify = || async {
        let (status, results) = f
            .json(
                "GET",
                "/api/search/combined?query=bright+color&limit=1",
                Value::Null,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{results}");
        assert_eq!(results["media"].as_array().unwrap().len(), 1);
        let (status, scene) = f
            .json("GET", "/api/search/scenes?query=blue", Value::Null)
            .await;
        assert_eq!(status, StatusCode::OK, "{scene}");
        assert_eq!(scene["items"].as_array().unwrap().len(), 2);
        let (status, closest) = f
            .request(
                "POST",
                "/api/search/by-image?limit=2",
                "multipart/form-data; boundary=cliptest",
                upload.clone(),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{closest}");
        assert_eq!(closest[0]["id"], 1);
        let (status, similar) = f
            .json("GET", "/api/media/1/get-similar?k=2", Value::Null)
            .await;
        assert_eq!(status, StatusCode::OK, "{similar}");
        assert_eq!(similar[0]["id"], 2);
        results["next_cursor"].as_str().unwrap().to_owned()
    };
    let cursor = verify().await;
    for (model, free) in [
        (ClipModel::VitB32, false),
        (ClipModel::default(), true),
        (ClipModel::VitL14, true),
    ] {
        let (status, job) = f.model(model, false, free).await;
        assert_eq!(status, StatusCode::OK, "{job}");
        f.task(job["task_id"].as_str().unwrap(), "completed").await;
        let (_, catalog) = f.json("GET", "/api/config/clip", Value::Null).await;
        assert_eq!(catalog["active"], json!(model));
        if free {
            assert!(catalog["freed_pages"].as_i64().unwrap() > 0);
        } else {
            assert!(catalog["models"].as_array().unwrap().iter().any(|entry| {
                entry["model"] == json!(ClipModel::default()) && entry["retained"] == true
            }));
        }
        let old = format!("/api/search/combined?query=bright+color&limit=1&cursor={cursor}");
        assert_eq!(
            f.json("GET", &old, Value::Null).await.0,
            StatusCode::CONFLICT
        );
        verify().await;
    }
    let missing = root.join("unavailable.png");
    f.media(3, &missing, None).await;
    let (status, job) = f.model(ClipModel::VitB32, false, true).await;
    assert_eq!(status, StatusCode::OK, "{job}");
    let failed = job["task_id"].as_str().unwrap();
    f.task(failed, "failed").await;
    let (_, errors) = f
        .json("GET", &format!("/api/tasks/{failed}/failures"), Value::Null)
        .await;
    assert!(
        errors[0]["path"]
            .as_str()
            .unwrap()
            .ends_with("unavailable.png"),
        "{errors}"
    );
    let (_, catalog) = f.json("GET", "/api/config/clip", Value::Null).await;
    assert_eq!(catalog["active"], json!(ClipModel::VitL14));
    verify().await;

    std::fs::copy(&photo, &missing).unwrap();
    let (status, job) = f.model(ClipModel::VitB32, false, true).await;
    assert_eq!(status, StatusCode::OK, "{job}");
    f.task(job["task_id"].as_str().unwrap(), "completed").await;
    let (_, catalog) = f.json("GET", "/api/config/clip", Value::Null).await;
    assert_eq!(catalog["active"], json!(ClipModel::VitB32));
    let (_, media) = f.json("GET", "/api/media/1", Value::Null).await;
    assert_eq!(media["media"]["is_favorite"], true);
    assert_eq!(media["persons"][0]["id"], 4);
    let (_, coverage) = f
        .json(
            "GET",
            "/api/media/1/processors/embedding_extractor",
            Value::Null,
        )
        .await;
    assert_eq!(coverage["embeddings_created"], true);
    f.state.pool().close().await;
}
