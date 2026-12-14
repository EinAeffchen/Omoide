//! P4-11/P4-12: `/api/stats`, `/api/memories` and `/api/version/update` on
//! the test library. The contract tool checks them against the Python
//! recordings; these pin the totals, the earlier-years rule of "on this
//! day", the highlight ranking, the query validation and the disabled
//! version check.
//!
//! `cargo test -p omoide-server --features load-dynamic`

mod common;

use axum::http::StatusCode;
use common::{fixture, ids};
use serde_json::json;

#[tokio::test(flavor = "multi_thread")]
async fn stats_count_the_library() {
    let f = fixture().await;
    let (status, _, r) = f.get("/api/stats").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        r["totals"],
        json!({"media": 4, "images": 3, "videos": 1, "favorites": 0, "size_bytes": 40,
               "video_seconds": 12.5, "with_gps": 1, "persons": 1, "faces": 2, "tags": 1,
               "albums": 0, "events": 0, "library_media": 4, "library_images": 3,
               "library_videos": 1, "missing_media": 0, "broken_media": 0})
    );
    assert_eq!(
        r["per_year"],
        json!([{"year": 2026, "images": 3, "videos": 1}])
    );
    assert_eq!(r["per_month"], json!([{"month": "2026-01", "count": 4}]));
    // the only EXIF row has no model
    assert_eq!(r["cameras"], json!([]));
    assert_eq!(
        r["top_tags"],
        json!([{"id": 7, "name": "spring", "count": 1}])
    );
    assert_eq!(
        r["top_people"],
        json!([{"id": 5, "name": "Ann", "count": 1}])
    );

    f.exec("UPDATE exifdata SET model = 'A7' WHERE media_id = 1")
        .await;
    let (_, _, r) = f.get("/api/stats/cameras").await;
    assert_eq!(r, json!([{"make": "SONY", "model": "A7", "count": 1}]));

    // F169: stored totals keep every media; the library counts match what
    // the galleries list (broken files hidden, missing ones still shown).
    f.exec("UPDATE media SET processing_error = 'decode failed' WHERE id = 2")
        .await;
    f.exec("UPDATE media SET missing_since = '2026-02-01 00:00:00.000000' WHERE id = 3")
        .await;
    let (_, _, r) = f.get("/api/stats").await;
    let t = &r["totals"];
    assert_eq!(
        (
            t["media"].as_i64(),
            t["images"].as_i64(),
            t["videos"].as_i64()
        ),
        (Some(4), Some(3), Some(1))
    );
    assert_eq!(
        (t["missing_media"].as_i64(), t["broken_media"].as_i64()),
        (Some(1), Some(1))
    );
    let all = ids(&f.get("/api/media/?limit=100").await.2);
    let images = ids(&f.get("/api/media/images?limit=100").await.2);
    let videos = ids(&f.get("/api/media/videos?limit=100").await.2);
    assert!(!all.contains(&2) && all.contains(&3), "{all:?}");
    assert_eq!(t["library_media"].as_i64(), Some(all.len() as i64));
    assert_eq!(t["library_images"].as_i64(), Some(images.len() as i64));
    assert_eq!(t["library_videos"].as_i64(), Some(videos.len() as i64));
}

#[tokio::test(flavor = "multi_thread")]
async fn memories_show_earlier_years_only() {
    let f = fixture().await;
    let (status, _, r) = f.get("/api/memories?date=2019-01-03").await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(r["detail"][0]["type"], "string_pattern_mismatch");
    let (status, _, _) = f.get("/api/memories?date=01-03&per_year=0").await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    // media 2 was taken on 01-03 of this year: not a memory yet
    let this_year = chrono::Local::now().format("%Y").to_string();
    f.exec(&format!(
        "UPDATE media SET created_at = '{this_year}-01-03 10:00:00.000000' WHERE id = 2"
    ))
    .await;
    for (id, created) in [
        (21, "2024-01-03 09:00:00.000000"),
        (22, "2024-01-03 08:00:00.000000"),
        (23, "2020-01-03 08:00:00.000000"),
    ] {
        f.exec(&format!(
            "INSERT INTO media (id, path, filename, size, inserted_at, created_at, views, \
             is_favorite, faces_extracted, embeddings_created, ran_auto_tagging, extracted_scenes, \
             missing_confirmed, thumbnail_path) VALUES ({id}, 'D:\\lib\\m{id}.jpg', 'm{id}.jpg', 1, \
             '2026-02-05 00:00:00.000000', '{created}', 0, 0, 1, 1, 1, 1, 0, 'media/0/{id}.jpg')"
        ))
        .await;
    }
    let (status, _, r) = f.get("/api/memories?date=01-03&per_year=1").await;
    assert_eq!(status, StatusCode::OK);
    let groups: Vec<(i64, Vec<i64>)> = r
        .as_array()
        .unwrap()
        .iter()
        .map(|g| {
            (
                g["year"].as_i64().unwrap(),
                g["items"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|m| m["id"].as_i64().unwrap())
                    .collect(),
            )
        })
        .collect();
    assert_eq!(groups, [(2024, vec![21]), (2020, vec![23])]);
}

#[tokio::test(flavor = "multi_thread")]
async fn highlights_rank_favorites_then_faces() {
    let f = fixture().await;
    let (status, _, r) = f.get("/api/memories/highlights").await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(r["detail"][0]["type"], "missing");
    let (status, _, _) = f.get("/api/memories/highlights?year=1899").await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    f.exec("UPDATE media SET is_favorite = 1 WHERE id = 3")
        .await;
    // without a thumbnail a media isn't browsable
    f.exec("UPDATE media SET thumbnail_path = NULL WHERE id = 1")
        .await;
    let (_, _, r) = f.get("/api/memories/highlights?year=2026").await;
    let ids: Vec<i64> = r
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_i64().unwrap())
        .collect();
    // favorite (4) > two faces (2) > newest capture
    assert_eq!(ids, [3, 2, 4]);
    let (_, _, r) = f.get("/api/memories/highlights?year=2026&limit=1").await;
    assert_eq!(r.as_array().unwrap().len(), 1);
    let (_, _, r) = f.get("/api/memories/highlights?year=2025").await;
    assert_eq!(r, json!([]));

    let (_, _, r) = f.get("/api/memories/highlights/years").await;
    assert_eq!(r, json!([{"year": 2026, "count": 3}]));
}

#[tokio::test(flavor = "multi_thread")]
async fn version_check_can_be_disabled() {
    let f = fixture().await;
    let mut s = (*f.state.settings()).clone();
    s.general.update_check_repo = None;
    f.state.set_settings(s);
    let (status, _, r) = f.get("/api/version/update").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        r,
        json!({"update_check_enabled": false, "current_version": f.state.version})
    );
}
