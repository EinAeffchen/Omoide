//! P4-3: the `/api/media` routes on a small library (the contract tool
//! checks them against the Python recordings; these pin the edge cases).
//!
//! `cargo test -p omoide-server --features load-dynamic`

mod common;

use axum::http::{StatusCode, header};
use common::{fixture, ids};
use serde_json::{Value, json};

#[tokio::test(flavor = "multi_thread")]
async fn normalized_tag_filters_do_not_repeat_media_and_embedding_status_uses_vectors() {
    let f = fixture().await;
    f.exec("INSERT INTO tag (id, name) VALUES (8, 'travel')")
        .await;
    f.exec("INSERT INTO mediataglink (media_id, tag_id) VALUES (1, 8), (2, 8)")
        .await;
    f.exec(
        "INSERT INTO personmedialink (person_id, media_id, created_at) VALUES(5, 1, '2026-02-01')",
    )
    .await;
    for uri in ["/api/media/?", "/api/person/5/media-appearances?"] {
        let query = format!("{uri}tags=%20spring%20%2Ctravel&tags=spring&tags=&limit=1");
        let (_, _, first) = f.get(&query).await;
        assert_eq!(ids(&first), [2]);
        let cursor = first["next_cursor"].as_str().unwrap();
        let (_, _, next) = f.get(&format!("{query}&cursor={cursor}")).await;
        assert_eq!(ids(&next), [1]);
    }
    // A tagged video on a later page must be found even when the first
    // unfiltered item is an image.
    f.exec("UPDATE media SET duration=5 WHERE id=1").await;
    assert_eq!(
        ids(&f
            .get("/api/media/?tags=travel&media_type=video&limit=1")
            .await
            .2),
        [1]
    );
    assert_eq!(
        ids(&f
            .get("/api/media/?tags=travel&media_type=image&limit=1")
            .await
            .2),
        [2]
    );
    // A tag whose name contains a comma is matched exactly, not split.
    f.exec("INSERT INTO tag (id, name) VALUES (9, 'travel, spring')")
        .await;
    f.exec("INSERT INTO mediataglink (media_id, tag_id) VALUES (3, 9)")
        .await;
    let (_, _, exact) = f.get("/api/media/?tags=%20travel,%20spring%20").await;
    assert_eq!(ids(&exact), [3]);
    let (_, _, split) = f.get("/api/media/?tags=spring,travel").await;
    assert_eq!(ids(&split), [2, 1]);
    let uri = "/api/media/2/processors/embedding_extractor";
    assert_eq!(f.get(uri).await.2["embeddings_created"], false);
    sqlx::query("INSERT INTO media_embeddings (media_id, embedding) VALUES (?, ?)")
        .bind(2)
        .bind(omoide_db::vectors::vector_to_blob(&[1.0; 512]))
        .execute(&f.state.pool())
        .await
        .unwrap();
    assert_eq!(f.get(uri).await.2["embeddings_created"], true);
}

#[tokio::test(flavor = "multi_thread")]
async fn library_filters_and_extended_orders_apply_before_paging() {
    let f = fixture().await;
    f.exec("UPDATE media SET width=4000, height=3000, size=100, views=3 WHERE id=1")
        .await;
    f.exec("UPDATE media SET width=2000, height=3000, size=300, is_favorite=1 WHERE id=2")
        .await;
    f.exec("UPDATE media SET width=4000, height=3000, size=200 WHERE id=3")
        .await;
    f.exec("UPDATE media SET width=1920, height=1080 WHERE id=4")
        .await;
    assert_eq!(
        ids(&f.get("/api/media/images?sort=oldest").await.2),
        [1, 3, 2]
    );
    assert_eq!(
        ids(&f.get("/api/media/images?sort=size_desc").await.2),
        [2, 3, 1]
    );
    assert_eq!(
        ids(&f.get("/api/media/images?sort=name_desc").await.2),
        [3, 2, 1]
    );
    assert_eq!(
        ids(&f.get("/api/media/images?sort=views_desc").await.2),
        [1, 3, 2]
    );
    assert_eq!(ids(&f.get("/api/media/images?min_pixels=12000000&orientation=landscape&favorite=false&filename=.JPG").await.2), [3,1]);
    assert_eq!(
        ids(&f
            .get("/api/media/images?max_pixels=6000000&orientation=portrait&favorite=true")
            .await
            .2),
        [2]
    );
    assert_eq!(
        ids(&f
            .get("/api/media/videos?min_duration=12&max_duration=13")
            .await
            .2),
        [4]
    );
    assert!(ids(&f.get("/api/media/videos?min_duration=13").await.2).is_empty());
    assert_eq!(
        ids(&f.get("/api/media/favorites?min_pixels=6000000").await.2),
        [2]
    );
    // Equal resolutions use the ID as a stable tie-breaker on every page.
    let (_, _, page) = f
        .get("/api/media/images?sort=resolution_desc&min_pixels=6000000&limit=1")
        .await;
    assert_eq!(ids(&page), [3]);
    let cursor = page["next_cursor"].as_str().unwrap();
    let (_, _, next) = f
        .get(&format!(
            "/api/media/images?sort=resolution_desc&min_pixels=6000000&limit=1&cursor={cursor}"
        ))
        .await;
    assert_eq!(ids(&next), [1]);
    let (status, _, _) = f
        .get(&format!(
            "/api/media/images?sort=resolution_desc&min_pixels=12000000&cursor={cursor}"
        ))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    for query in [
        "min_duration=-1",
        "min_pixels=NaN",
        "min_pixels=2&max_pixels=1",
        "min_duration=2&max_duration=1",
    ] {
        assert_eq!(
            f.get(&format!("/api/media/videos?{query}")).await.0,
            StatusCode::BAD_REQUEST
        );
    }
    // Duration sorts are honored for videos, and paging survives unknown sizes.
    f.exec("UPDATE media SET duration=5, width=NULL, height=NULL WHERE id=2")
        .await;
    assert_eq!(
        ids(&f.get("/api/media/videos?sort=duration_asc").await.2),
        [2, 4]
    );
    assert_eq!(
        ids(&f.get("/api/media/videos?sort=duration_desc").await.2),
        [4, 2]
    );
    assert_eq!(ids(&f.get("/api/media/videos?min_pixels=1").await.2), [4]);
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
    let (status, _, body) = f.get("/api/media/?sort=unsupported&limit=0").await;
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
async fn folders_browse_paths_with_a_leading_slash() {
    let f = fixture().await;
    f.exec("UPDATE media SET path = replace(replace(path, 'D:\\lib', '/media'), '\\', '/')")
        .await;
    let (_, _, root) = f.get("/api/media/folders").await;
    assert_eq!(root["folders"][0]["path"], "media");
    let (_, _, media) = f.get("/api/media/folders?parent=media").await;
    assert_eq!(media["direct_media_count"], 1);
    assert_eq!(media["folders"][0]["path"], "media/a");
    assert_eq!(media["folders"][1]["path"], "media/b");
    for folder in ["media/b", "/media/b"] {
        let uri = format!("/api/media/?folder={folder}");
        assert_eq!(ids(&f.get(&uri).await.2), [3], "{folder}");
    }
    let uri = "/api/media/?folder=media&recursive=false";
    assert_eq!(ids(&f.get(uri).await.2), [4]);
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
    assert_eq!(detail["faces"].as_array().unwrap().len(), 1);
    assert_eq!(detail["faces"][0]["id"], 11);
    assert_eq!(detail["faces"][0]["person_id"], 5);
    f.exec("UPDATE face SET bbox='[1.0, 2.0, 3.0, 4.0]' WHERE id=11")
        .await;
    assert_eq!(
        f.get("/api/media/2").await.2["faces"][0]["bbox"],
        json!([1, 2, 3, 4])
    );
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
