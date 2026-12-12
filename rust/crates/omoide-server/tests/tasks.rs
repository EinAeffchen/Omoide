//! P4-7: the `/api/tasks` routes on the test library. The contract tool
//! checks them against the Python recordings (with the tasks run); these
//! pin the guards, validation, cancelling, progress and failures.
//!
//! `cargo test -p omoide-server --features load-dynamic`

mod common;

use axum::http::StatusCode;
use common::{Fixture, fixture};
use omoide_config::VideoConversionMode;
use omoide_tasks::state::{record_task_failure, set_task_progress_extras};
use serde_json::{Value, json};

#[tokio::test(flavor = "multi_thread")]
async fn saved_processor_pause_resume_cancel_and_concurrent_requests() {
    let f = fixture().await;
    let (a, b) = tokio::join!(
        launch(&f, "/api/tasks/run_processor/blur?force=true"),
        launch(&f, "/api/tasks/run_processor/blur?force=true"),
    );
    assert_eq!(a.0, StatusCode::OK);
    assert_eq!(b.0, StatusCode::OK);
    assert_eq!(
        a.1["id"], b.1["id"],
        "pending requests must share one worker"
    );
    let id = a.1["id"].as_str().unwrap();
    let (_, _, task) = f.get(&format!("/api/tasks/{id}")).await;
    assert_eq!(task["processor_name"], "blur");
    assert_eq!(task["force"], true);
    assert_eq!(
        launch(&f, "/api/tasks/run_processor/faces?force=true")
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        launch(&f, "/api/tasks/run_processor/blur?force=false")
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        launch(&f, "/api/tasks/run_processor/no_such_processor")
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        launch(&f, &format!("/api/tasks/{id}/pause")).await.1["status"],
        "paused"
    );
    assert_eq!(
        launch(&f, &format!("/api/tasks/{id}/pause")).await.0,
        StatusCode::OK
    );
    assert_eq!(
        launch(&f, "/api/tasks/run_processor/blur?force=true")
            .await
            .0,
        StatusCode::CONFLICT
    );
    f.exec(&format!(
        "INSERT INTO processor_run_item (task_id, media_id) VALUES ('{id}', 1), ('{id}', 2)"
    ))
    .await;
    f.exec(&format!(
        "UPDATE processor_run SET initialized = 1 WHERE task_id = '{id}'"
    ))
    .await;
    f.exec(&format!(
        "UPDATE processingtask SET total = 4, processed = 2 WHERE id = '{id}'"
    ))
    .await;
    let resume_path = format!("/api/tasks/{id}/resume");
    let (a, b) = tokio::join!(launch(&f, &resume_path), launch(&f, &resume_path));
    assert!(
        (a.0 == StatusCode::OK && b.0 == StatusCode::BAD_REQUEST)
            || (b.0 == StatusCode::OK && a.0 == StatusCode::BAD_REQUEST)
    );
    let (_, _, task) = f.get(&format!("/api/tasks/{id}")).await;
    assert_eq!(
        (task["total"].as_i64(), task["processed"].as_i64()),
        (Some(4), Some(2))
    );
    f.exec(&format!(
        "UPDATE processingtask SET status = 'running' WHERE id = '{id}'"
    ))
    .await;
    assert_eq!(
        launch(&f, &format!("/api/tasks/{id}/pause")).await.1["status"],
        "pausing"
    );
    assert_eq!(
        launch(&f, &format!("/api/tasks/{id}/resume")).await.0,
        StatusCode::BAD_REQUEST
    );
    // A worker acknowledges PAUSED only after the current file and lock release.
    f.exec(&format!(
        "UPDATE processingtask SET status = 'paused' WHERE id = '{id}'"
    ))
    .await;
    let (status, other) = launch(&f, "/api/tasks/run_processor/exif?force=true").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        launch(&f, &format!("/api/tasks/{id}/resume")).await.0,
        StatusCode::CONFLICT
    );
    let (_, _, active) = f.get("/api/tasks/active").await;
    assert!(
        active
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["id"] == id && t["status"] == "paused")
    );
    assert_eq!(
        launch(&f, &format!("/api/tasks/{id}/cancel")).await.0,
        StatusCode::OK
    );
    assert_eq!(
        launch(&f, &format!("/api/tasks/{id}/resume")).await.0,
        StatusCode::BAD_REQUEST
    );
    let queued: i64 =
        sqlx::query_scalar("SELECT count(*) FROM processor_run_item WHERE task_id = ?")
            .bind(id)
            .fetch_one(&f.state.pool())
            .await
            .unwrap();
    assert_eq!(queued, 0);
    assert_eq!(
        launch(
            &f,
            &format!("/api/tasks/{}/cancel", other["id"].as_str().unwrap())
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        launch(&f, "/api/tasks/does-not-exist/pause").await.0,
        StatusCode::NOT_FOUND
    );
    let (_, normal) = launch(&f, "/api/tasks/build_events").await;
    let normal_id = normal["id"].as_str().unwrap();
    assert_eq!(
        launch(&f, &format!("/api/tasks/{normal_id}/pause")).await.0,
        StatusCode::BAD_REQUEST
    );
    let mut settings = (*f.state.settings()).clone();
    settings.general.presentation_mode = true;
    f.state.set_settings(settings);
    for action in ["pause", "resume", "cancel"] {
        assert_eq!(
            launch(&f, &format!("/api/tasks/{id}/{action}")).await.0,
            StatusCode::FORBIDDEN
        );
    }
}

async fn launch(f: &Fixture, path: &str) -> (StatusCode, Value) {
    let (status, _, r) = f.json("POST", path, Value::Null).await;
    (status, r)
}

fn keys(v: &Value) -> Vec<&str> {
    v.as_object().unwrap().keys().map(String::as_str).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn launches_reuse_a_running_task_of_the_type() {
    let f = fixture().await;
    let (status, a) = launch(&f, "/api/tasks/compute_blur_scores").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (a["status"].as_str(), a["total"].as_i64()),
        (Some("pending"), Some(0))
    );
    assert!(a["created_at"].as_str().unwrap().ends_with('Z'));
    // only a running task is reused (a pending one gets a sibling)
    let (_, b) = launch(&f, "/api/tasks/compute_blur_scores").await;
    assert_ne!(a["id"], b["id"]);
    f.exec(&format!(
        "UPDATE processingtask SET status = 'running' WHERE id = '{}'",
        a["id"].as_str().unwrap()
    ))
    .await;
    let (_, b) = launch(&f, "/api/tasks/compute_blur_scores").await;
    assert_eq!(a["id"], b["id"]);
    let (_, c) = launch(&f, "/api/tasks/build_events").await;
    assert_ne!(a["id"], c["id"]);
    for (path, task_type) in [
        ("/api/tasks/process_media", "process_media"),
        ("/api/tasks/cluster_persons", "cluster_persons"),
        ("/api/tasks/scan", "scan"),
        ("/api/tasks/find_duplicates?threshold=4", "find_duplicates"),
        ("/api/tasks/clean_missing_files", "clean_missing_files"),
        ("/api/tasks/geocode_places", "geocode_places"),
        ("/api/tasks/run_processor/blur?force=true", "run_processor"),
        (
            "/api/tasks/backfill_face_timestamps",
            "backfill_face_timestamps",
        ),
        ("/api/tasks/backfill_face_quality", "backfill_face_quality"),
    ] {
        let (status, r) = launch(&f, path).await;
        assert_eq!(
            (status, r["task_type"].as_str()),
            (StatusCode::OK, Some(task_type)),
            "{path}"
        );
    }
    let (_, _, r) = f
        .json(
            "POST",
            "/api/tasks/run_processors_for_media",
            json!({"media_ids": [1], "processor_names": ["blur"]}),
        )
        .await;
    assert_eq!(r["task_type"], "run_processor_for_media");

    // active: every pending task, with the transient fields
    let (_, _, active) = f.get("/api/tasks/active").await;
    assert_eq!(active.as_array().unwrap().len(), 13);
    assert_eq!(active[0]["failure_count"], 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn guards_and_validation() {
    let f = fixture().await;
    let mut s = (*f.state.settings()).clone();
    s.general.media_dirs.clear();
    s.video.auto_convert = VideoConversionMode::Off;
    f.state.set_settings(s);
    assert_eq!(
        launch(&f, "/api/tasks/scan").await,
        (
            StatusCode::BAD_REQUEST,
            json!({"detail": "No media directories configured."})
        )
    );
    assert_eq!(
        launch(&f, "/api/tasks/convert_videos").await,
        (
            StatusCode::BAD_REQUEST,
            json!({"detail": "Choose a video conversion mode in the settings first."})
        )
    );
    let (status, r) = launch(&f, "/api/tasks/find_duplicates?threshold=x").await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(r["detail"][0]["loc"], json!(["query", "threshold"]));
    let (_, r) = launch(&f, "/api/tasks/run_processor/blur?force=maybe").await;
    assert_eq!(r["detail"][0]["type"], "bool_parsing");
    let (status, _, r) = f
        .json(
            "POST",
            "/api/tasks/run_processors_for_media",
            json!({"media_ids": ["a"], "processor_names": ["blur", 3]}),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let locs: Vec<&Value> = r["detail"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| &e["loc"])
        .collect();
    assert_eq!(
        locs,
        [
            &json!(["body", "media_ids", 0]),
            &json!(["body", "processor_names", 1])
        ]
    );
    assert_eq!(r["detail"][1]["type"], "string_type");

    let mut s = (*f.state.settings()).clone();
    s.general.presentation_mode = true;
    f.state.set_settings(s);
    let (status, _) = launch(&f, "/api/tasks/build_events").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, _) = f.get("/api/tasks/active").await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_progress_and_failures() {
    let f = fixture().await;
    let (_, task) = launch(&f, "/api/tasks/build_events").await;
    let id = task["id"].as_str().unwrap().to_string();

    // without progress: the failure count comes before the defaults
    let (_, _, r) = f.get(&format!("/api/tasks/{id}")).await;
    assert_eq!(
        keys(&r),
        [
            "id",
            "task_type",
            "status",
            "total",
            "processed",
            "created_at",
            "started_at",
            "finished_at",
            "failure_count",
            "current_item",
            "current_step",
            "merge_total",
            "merge_processed",
            "merge_pending"
        ]
    );
    // progress and failures live in memory
    let mut extras = serde_json::Map::new();
    extras.insert("merge_total".into(), json!(9));
    extras.insert("unknown".into(), json!(1));
    set_task_progress_extras(&id, Some("a.jpg"), Some("faces"), extras);
    record_task_failure(&id, "b.jpg", "broken");
    let (_, _, r) = f.get(&format!("/api/tasks/{id}")).await;
    assert_eq!(
        (r["current_item"].as_str(), r["current_step"].as_str()),
        (Some("b.jpg"), Some("error"))
    );
    assert_eq!(
        (r["merge_total"].as_i64(), r["failure_count"].as_i64()),
        (Some(9), Some(1))
    );
    assert!(r.get("unknown").is_none());
    assert_eq!(
        keys(&r)[8..11],
        ["current_item", "current_step", "merge_total"]
    );
    let (_, _, r) = f.get(&format!("/api/tasks/{id}/failures")).await;
    assert_eq!(r, json!([{"path": "b.jpg", "reason": "broken"}]));

    // cancelling answers {} like Python's expired row
    let (status, _, r) = f
        .json("POST", &format!("/api/tasks/{id}/cancel"), Value::Null)
        .await;
    assert_eq!((status, r), (StatusCode::OK, json!({})));
    let (_, _, r) = f.get(&format!("/api/tasks/{id}")).await;
    assert_eq!(r["status"], "cancelled");
    assert!(r["finished_at"].as_str().unwrap().ends_with('Z'));
    let (status, _, r) = f
        .json("POST", &format!("/api/tasks/{id}/cancel"), Value::Null)
        .await;
    assert_eq!(
        (status, r),
        (
            StatusCode::BAD_REQUEST,
            json!({"detail": "Cannot cancel task in status cancelled"})
        )
    );
    let (_, _, active) = f.get("/api/tasks/active").await;
    assert_eq!(active, json!([]));

    for path in ["/api/tasks/nope", "/api/tasks/nope/failures"] {
        let (status, _, r) = f.get(path).await;
        assert_eq!(
            (status, r),
            (StatusCode::NOT_FOUND, json!({"detail": "Task not found"}))
        );
    }
    let (status, _, _) = f.json("POST", "/api/tasks/nope/cancel", Value::Null).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread")]
async fn completed_lists_the_latest_of_each_type() {
    let f = fixture().await;
    f.exec(
        "INSERT INTO processingtask (id, task_type, status, total, processed, created_at, finished_at) VALUES \
         ('a', 'scan', 'completed', 1, 1, '2026-01-01 00:00:00.000000', '2026-01-01 01:00:00.000000'), \
         ('b', 'scan', 'completed', 2, 2, '2026-01-02 00:00:00.000000', '2026-01-02 01:00:00.000000'), \
         ('c', 'scan', 'failed', 3, 3, '2026-01-03 00:00:00.000000', '2026-01-03 01:00:00.000000'), \
         ('d', 'build_events', 'completed', 4, 4, '2026-01-01 00:00:00.000000', NULL)",
    )
    .await;
    let (_, _, r) = f.get("/api/tasks/completed").await;
    let mut got: Vec<(&str, &str)> = r
        .as_array()
        .unwrap()
        .iter()
        .map(|t| (t["task_type"].as_str().unwrap(), t["id"].as_str().unwrap()))
        .collect();
    got.sort();
    assert_eq!(got, [("build_events", "d"), ("scan", "b")]);
    assert_eq!(keys(&r[0]).len(), 8);
}
