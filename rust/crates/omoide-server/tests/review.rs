//! P4-9: the review routes (`/api/blur`, `/untagged`, `/missing`,
//! `/duplicates`, ...) on the test library. The contract tool checks them
//! against the Python recordings; these pin the resolve validation, the
//! read-only skip, the missing flags and the duplicate-group resolve.
//!
//! `cargo test -p omoide-server --features load-dynamic`

mod common;

use axum::http::StatusCode;
use common::{Fixture, fixture, ids};
use serde_json::json;

async fn count(f: &Fixture, sql: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_string()))
        .fetch_one(&f.state.pool())
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn untagged_lists_and_resolves() {
    let f = fixture().await;
    let (status, _, page) = f.get("/api/untagged").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (ids(&page), page["total"].as_i64()),
        (vec![4, 3, 1], Some(3))
    );
    let keys: Vec<&str> = page["items"][0]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        [
            "id",
            "filename",
            "path",
            "size",
            "thumbnail_path",
            "width",
            "height",
            "duration",
            "inserted_at"
        ]
    );
    let (_, _, page) = f.get("/api/untagged?media_type=video").await;
    assert_eq!(ids(&page), [4]);
    let (_, _, page) = f.get("/api/untagged?limit=2").await;
    assert_eq!(ids(&page), [4, 3]);
    let cursor = page["next_cursor"].as_str().unwrap().to_owned();
    let (_, _, page) = f
        .get(&format!("/api/untagged?limit=2&cursor={cursor}"))
        .await;
    assert_eq!(ids(&page), [1]);

    let (status, _, _) = f
        .json("POST", "/api/untagged/resolve", json!({"action": "NOPE"}))
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, _, r) = f
        .json(
            "POST",
            "/api/untagged/resolve",
            json!({"action": "DELETE_RECORDS"}),
        )
        .await;
    assert_eq!(
        (status, r),
        (
            StatusCode::BAD_REQUEST,
            json!({"detail": "No media IDs provided."})
        )
    );
    // media 2 is tagged, so it does not match the filter
    let (status, _, r) = f
        .json(
            "POST",
            "/api/untagged/resolve",
            json!({"action": "DELETE_RECORDS", "media_ids": [2]}),
        )
        .await;
    assert_eq!(
        (status, r),
        (
            StatusCode::NOT_FOUND,
            json!({"detail": "No matching media found."})
        )
    );
    let (status, _, r) = f
        .json(
            "POST",
            "/api/untagged/resolve",
            json!({"action": "DELETE_RECORDS", "media_ids": [3, 2]}),
        )
        .await;
    assert_eq!((status, r), (StatusCode::OK, json!({"removed": 1})));
    let (_, _, page) = f.get("/api/untagged").await;
    assert_eq!(ids(&page), [4, 1]);
}

#[tokio::test(flavor = "multi_thread")]
async fn no_persons_leaves_out_hand_linked_media() {
    let f = fixture().await;
    f.exec(
        "INSERT INTO personmedialink (person_id, media_id, created_at) VALUES \
         (5, 3, '2026-03-01 00:00:00.000000')",
    )
    .await;
    for scope in ["processed", "all"] {
        let (_, _, page) = f.get(&format!("/api/nopersons?scope={scope}")).await;
        assert_eq!((ids(&page), page["total"].as_i64()), (vec![4, 1], Some(2)));
    }
    let (status, _, r) = f
        .json(
            "POST",
            "/api/nopersons/resolve",
            json!({"action": "DELETE_RECORDS", "select_all": true}),
        )
        .await;
    assert_eq!((status, r), (StatusCode::OK, json!({"removed": 2})));
    assert_eq!(
        count(&f, "SELECT COUNT(*) FROM media WHERE id IN (2, 3)").await,
        2
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn blacklisting_a_path_twice_keeps_one_row() {
    let f = fixture().await;
    let (_, _, r) = f
        .json(
            "POST",
            "/api/untagged/resolve",
            json!({"action": "BLACKLIST_RECORDS", "media_ids": [1]}),
        )
        .await;
    assert_eq!(r, json!({"removed": 1}));
    // the same file imported again and blacklisted again (Python raised an
    // IntegrityError here)
    f.exec(
        "INSERT INTO media (id, path, filename, size, inserted_at, created_at, views, is_favorite, \
         faces_extracted, embeddings_created, ran_auto_tagging, extracted_scenes, missing_confirmed) \
         VALUES (9, 'D:\\lib\\a\\1.jpg', '1.jpg', 10, '2026-02-05 00:00:00.000000', \
         '2026-01-01 10:00:00.000000', 0, 0, 1, 1, 1, 1, 0)",
    )
    .await;
    let (status, _, r) = f
        .json(
            "POST",
            "/api/untagged/resolve",
            json!({"action": "BLACKLIST_RECORDS", "media_ids": [9]}),
        )
        .await;
    assert_eq!((status, r), (StatusCode::OK, json!({"removed": 1})));
    assert_eq!(count(&f, "SELECT COUNT(*) FROM blacklist").await, 1);
    assert_eq!(
        count(&f, "SELECT COUNT(*) FROM media WHERE id IN (1, 9)").await,
        0
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn delete_files_skips_read_only_folders() {
    let f = fixture().await;
    let lib = f.state.settings().general.media_dirs[0].path.clone();
    std::fs::create_dir_all(&lib).unwrap();
    let file = lib.join("blurry.jpg");
    std::fs::write(&file, b"x").unwrap();
    f.exec(&format!(
        "INSERT INTO media (id, path, filename, size, inserted_at, created_at, views, is_favorite, \
         faces_extracted, embeddings_created, ran_auto_tagging, extracted_scenes, missing_confirmed, \
         laplacian_score) VALUES (20, '{}', 'blurry.jpg', 1, '2026-02-05 00:00:00.000000', \
         '2026-01-01 10:00:00.000000', 0, 0, 1, 1, 1, 1, 0, 5.0)",
        file.display()
    ))
    .await;
    let (_, _, page) = f.get("/api/blur").await;
    assert_eq!(ids(&page), [20]);
    assert_eq!(page["items"][0]["laplacian_score"], 5.0);

    let body = json!({"action": "DELETE_FILES", "media_ids": [20]});
    let (status, _, r) = f.json("POST", "/api/blur/resolve", body.clone()).await;
    assert_eq!((status, r), (StatusCode::OK, json!({"removed": 0})));
    assert!(file.exists());
    assert_eq!(
        count(&f, "SELECT COUNT(*) FROM media WHERE id = 20").await,
        1
    );

    let mut s = (*f.state.settings()).clone();
    s.general.media_dirs[0].read_only = false;
    f.state.set_settings(s);
    let (_, _, r) = f.json("POST", "/api/blur/resolve", body).await;
    assert_eq!(r, json!({"removed": 1}));
    assert!(!file.exists());
    assert_eq!(
        count(&f, "SELECT COUNT(*) FROM media WHERE id = 20").await,
        0
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn missing_flags_reset_and_confirm() {
    let f = fixture().await;
    f.exec("UPDATE media SET missing_since = '2026-03-01 00:00:00.000000' WHERE id IN (1, 3)")
        .await;
    let (status, _, page) = f.get("/api/missing/").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!((ids(&page), page["total"].as_i64()), (vec![3, 1], Some(2)));

    let (status, _, r) = f.json("POST", "/api/missing/confirm", json!({})).await;
    assert_eq!(
        (status, r),
        (
            StatusCode::BAD_REQUEST,
            json!({"detail": "No media selected"})
        )
    );
    // media 2 is not flagged, so only 1 is cleared
    let (_, _, r) = f
        .json("POST", "/api/missing/reset", json!({"media_ids": [1, 2]}))
        .await;
    assert_eq!(r, json!({"cleared": 1}));
    let (_, _, r) = f
        .json("POST", "/api/missing/confirm", json!({"select_all": true}))
        .await;
    assert_eq!(r, json!({"deleted": 1}));
    assert_eq!(
        count(&f, "SELECT COUNT(*) FROM media WHERE id = 3").await,
        0
    );
    let (_, _, page) = f.get("/api/missing/").await;
    assert_eq!(page["total"], 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn missing_cleanup_respects_folder_boundaries_and_separators() {
    let f = fixture().await;
    f.exec("UPDATE media SET missing_since = '2026-03-01 00:00:00.000000' WHERE id <= 3")
        .await;
    f.exec("UPDATE media SET path = CASE id WHEN 1 THEN 'D:\\Trips\\1.jpg' WHEN 2 THEN 'D:/Trips/child/2.jpg' ELSE 'D:\\Trips-old\\3.jpg' END WHERE id <= 3").await;
    let (_, _, result) = f.get("/api/missing/?path_prefix=D%3A%5CTrips%5C").await;
    assert_eq!(ids(&result), [2, 1]);
    let (_, _, result) = f
        .json(
            "POST",
            "/api/missing/confirm",
            json!({"select_all": true, "path_prefix": "D:/Trips"}),
        )
        .await;
    assert_eq!(result["deleted"], 2);
    assert_eq!(ids(&f.get("/api/missing/").await.2), [3]);
}

#[tokio::test(flavor = "multi_thread")]
async fn duplicate_file_resolution_retains_read_only_members() {
    let f = fixture().await;
    let mut settings = (*f.state.settings()).clone();
    let locked = settings.general.media_dirs[0].path.clone();
    let writable = locked.with_file_name("writable");
    for dir in [&locked, &writable] {
        std::fs::create_dir_all(dir).unwrap();
    }
    settings
        .general
        .media_dirs
        .push(omoide_config::MediaDirectory {
            path: writable.clone(),
            read_only: false,
        });
    f.state.set_settings(settings);
    let files = [
        writable.join("master.jpg"),
        writable.join("extra.jpg"),
        locked.join("extra.jpg"),
    ];
    for (id, path) in (1..).zip(&files) {
        std::fs::write(path, b"original").unwrap();
        sqlx::query("UPDATE media SET path = ? WHERE id = ?")
            .bind(path.to_string_lossy())
            .bind(id)
            .execute(&f.state.pool())
            .await
            .unwrap();
    }
    f.exec("INSERT INTO duplicategroup (id, created_at) VALUES (8, '2026-03-01 00:00:00.000000')")
        .await;
    f.exec("INSERT INTO duplicatemedia (group_id, media_id) VALUES (8, 1), (8, 2), (8, 3)")
        .await;
    let (status, _, result) = f
        .json(
            "POST",
            "/api/duplicates/resolve",
            json!({"group_id": 8, "action": "DELETE_FILES", "master_media_id": 1}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (
            result["deleted_files"].as_i64(),
            result["kept_files"].as_i64()
        ),
        (Some(1), Some(2))
    );
    assert_eq!(result["skipped_read_only"], 1);
    assert_eq!(result["group_remaining"], true);
    assert_eq!(
        count(
            &f,
            "SELECT count(*) FROM duplicatemedia WHERE group_id = 8 AND media_id IN (1, 3)"
        )
        .await,
        2
    );
    assert!(files[0].is_file() && !files[1].exists() && files[2].is_file());

    // a writable member whose file cannot be removed keeps its record and
    // the group, and is reported as failed rather than deleted
    let stuck = writable.join("stuck.jpg");
    std::fs::create_dir_all(stuck.join("inside")).unwrap();
    sqlx::query("UPDATE media SET path = ? WHERE id = 4")
        .bind(stuck.to_string_lossy())
        .execute(&f.state.pool())
        .await
        .unwrap();
    f.exec("INSERT INTO duplicategroup (id, created_at) VALUES (9, '2026-03-01 00:00:00.000000')")
        .await;
    f.exec("INSERT INTO duplicatemedia (group_id, media_id) VALUES (9, 1), (9, 4)")
        .await;
    let (status, _, result) = f
        .json(
            "POST",
            "/api/duplicates/resolve",
            json!({"group_id": 9, "action": "DELETE_FILES", "master_media_id": 1}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (
            result["failed_files"].as_i64(),
            result["deleted_files"].as_i64(),
            result["skipped_read_only"].as_i64(),
            result["group_remaining"].as_bool(),
        ),
        (Some(1), Some(0), Some(0), Some(true))
    );
    assert_eq!(
        result["message"],
        "Group 9 still contains unresolved duplicates."
    );
    assert_eq!(
        count(&f, "SELECT count(*) FROM media WHERE id = 4").await,
        1
    );
    assert_eq!(
        count(&f, "SELECT count(*) FROM duplicatemedia WHERE group_id = 9").await,
        2
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn duplicate_groups_resolve() {
    let f = fixture().await;
    f.exec(
        "INSERT INTO duplicategroup (id, created_at) VALUES (1, '2026-03-01 00:00:00.000000'), \
         (2, '2026-03-01 00:00:00.000000'), (3, '2026-03-01 00:00:00.000000')",
    )
    .await;
    f.exec(
        "INSERT INTO duplicatemedia (group_id, media_id) VALUES (1, 2), (1, 1), (2, 1), (2, 3), (3, 4)",
    )
    .await;
    let (status, _, page) = f.get("/api/duplicates").await;
    assert_eq!(status, StatusCode::OK);
    assert!(page["items"].as_array().unwrap().len() >= 2);

    let (status, _, _) = f
        .json(
            "POST",
            "/api/duplicates/resolve",
            json!({"group_id": 99, "action": "MARK_NOT_DUPLICATE"}),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, r) = f
        .json(
            "POST",
            "/api/duplicates/resolve",
            json!({"group_id": 3, "action": "MARK_NOT_DUPLICATE"}),
        )
        .await;
    assert_eq!(
        (status, r),
        (
            StatusCode::BAD_REQUEST,
            json!({"detail": "Duplicate group must contain at least two items."})
        )
    );

    let (status, _, _) = f
        .json(
            "POST",
            "/api/duplicates/resolve",
            json!({"group_id": 1, "action": "MARK_NOT_DUPLICATE"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        count(
            &f,
            "SELECT COUNT(*) FROM duplicateignore WHERE media_id_a = 1 AND media_id_b = 2"
        )
        .await,
        1
    );
    assert_eq!(
        count(&f, "SELECT COUNT(*) FROM duplicategroup WHERE id = 1").await,
        0
    );

    let (status, _, r) = f
        .json(
            "POST",
            "/api/duplicates/resolve",
            json!({"group_id": 2, "action": "DELETE_RECORDS"}),
        )
        .await;
    assert_eq!(
        (status, r),
        (
            StatusCode::BAD_REQUEST,
            json!({"detail": "master_media_id is required."})
        )
    );
    let (status, _, _) = f
        .json(
            "POST",
            "/api/duplicates/resolve",
            json!({"group_id": 2, "action": "DELETE_RECORDS", "master_media_id": 2}),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = f
        .json(
            "POST",
            "/api/duplicates/resolve",
            json!({"group_id": 2, "action": "DELETE_RECORDS", "master_media_id": 1}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        count(&f, "SELECT COUNT(*) FROM media WHERE id IN (1, 3)").await,
        1
    );
    assert_eq!(
        count(&f, "SELECT COUNT(*) FROM duplicategroup WHERE id = 2").await,
        0
    );
}
