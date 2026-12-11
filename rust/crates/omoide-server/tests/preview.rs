mod common;

use axum::http::StatusCode;
use common::fixture;
use serde_json::json;

#[tokio::test(flavor = "multi_thread")]
async fn missing_original_and_presentation_mode_never_generate() {
    let f = fixture().await;
    let url = "/api/media/1/preview";
    assert_eq!(f.get(url).await.2["state"], "original_missing");
    assert_eq!(
        f.json("POST", url, json!(null)).await.2["state"],
        "original_missing"
    );
    assert_eq!(
        f.get("/api/media/999/preview").await.0,
        StatusCode::NOT_FOUND
    );
    let mut settings = (*f.state.settings()).clone();
    settings.general.presentation_mode = true;
    f.state.set_settings(settings);
    assert_eq!(
        f.json("POST", url, json!(null)).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(f.get(url).await.0, StatusCode::OK);
}

#[tokio::test(flavor = "multi_thread")]
async fn retry_records_failure_recovers_stale_path_and_preserves_other_errors() {
    let f = fixture().await;
    let source = f.state.settings().general.data_dir.join("source.png");
    sqlx::query("UPDATE media SET path = ? WHERE id=1")
        .bind(source.to_string_lossy().as_ref())
        .execute(&f.state.pool())
        .await
        .unwrap();
    std::fs::write(&source, b"broken image").unwrap();
    let url = "/api/media/1/preview";
    assert_eq!(f.get(url).await.2["state"], "preview_missing");
    let result = f.json("POST", url, json!(null)).await;
    assert_eq!(result.0, StatusCode::OK);
    assert_eq!(result.2["state"], "preview_failed");
    assert!(result.2["error"].as_str().unwrap().starts_with("Preview: "));
    assert_eq!(f.get(url).await.2["state"], "preview_failed");

    image::RgbImage::new(24, 12).save(&source).unwrap();
    let result = f.json("POST", url, json!(null)).await.2;
    assert_eq!(result["state"], "ready");
    assert!(result["error"].is_null());
    let path = f
        .state
        .settings()
        .general
        .thumb_dir()
        .join(result["thumbnail_path"].as_str().unwrap());
    assert_eq!(image::open(&path).unwrap().width(), 24);
    // A stale database path is diagnosed from the filesystem, not its string.
    std::fs::remove_file(path).unwrap();
    assert_eq!(f.get(url).await.2["state"], "preview_missing");
    f.exec("UPDATE media SET processing_error = 'Face inference failed' WHERE id=1")
        .await;
    assert_eq!(f.get(url).await.2["state"], "preview_missing");
    std::fs::write(&source, b"broken again").unwrap();
    let failed = f.json("POST", url, json!(null)).await.2;
    assert_eq!(failed["state"], "preview_failed");
    assert!(
        failed["error"]
            .as_str()
            .unwrap()
            .contains("Face inference failed")
    );
    image::RgbImage::new(24, 12).save(&source).unwrap();
    let result = f.json("POST", url, json!(null)).await.2;
    assert_eq!(result["state"], "ready");
    assert_eq!(result["error"], "Face inference failed");
}

#[tokio::test(flavor = "multi_thread")]
async fn thumbnail_write_failure_is_persisted() {
    let f = fixture().await;
    let source = f.state.settings().general.data_dir.join("source.png");
    image::RgbImage::new(24, 12).save(&source).unwrap();
    sqlx::query("UPDATE media SET path = ? WHERE id=1")
        .bind(source.to_string_lossy().as_ref())
        .execute(&f.state.pool())
        .await
        .unwrap();
    let thumb_dir = f.state.settings().general.thumb_dir();
    std::fs::create_dir_all(thumb_dir.parent().unwrap()).unwrap();
    if thumb_dir.exists() {
        std::fs::remove_dir_all(&thumb_dir).unwrap();
    }
    std::fs::write(&thumb_dir, b"file blocks preview directory").unwrap();
    let result = f.json("POST", "/api/media/1/preview", json!(null)).await.2;
    assert_eq!(result["state"], "preview_failed");
    assert!(result["error"].as_str().unwrap().contains("thumbnail"));
    assert_eq!(f.get("/api/media/1/preview").await.2, result);
}
