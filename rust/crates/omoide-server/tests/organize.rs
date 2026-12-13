//! P4-8: the `/api/albums`, `/api/events` and `/api/places` routes on the
//! test library. The contract tool checks them against the Python
//! recordings; these pin validation, covers, the event conversion's name
//! fallback and the "Unknown" country.
//!
//! `cargo test -p omoide-server --features load-dynamic`

mod common;

use axum::http::StatusCode;
use common::{fixture, ids};
use serde_json::json;

#[tokio::test(flavor = "multi_thread")]
async fn albums_validate_and_keep_covers_in_the_album() {
    let f = fixture().await;
    let (status, _, r) = f.json("POST", "/api/albums", json!({"name": ""})).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        r["detail"][0],
        json!({"type": "string_too_short", "loc": ["body", "name"],
               "msg": "String should have at least 1 character", "input": "",
               "ctx": {"min_length": 1}})
    );
    let (_, _, r) = f
        .json("POST", "/api/albums", json!({"name": "x".repeat(201)}))
        .await;
    assert_eq!(
        r["detail"][0]["msg"],
        "String should have at most 200 characters"
    );

    let (status, _, a) = f
        .json(
            "POST",
            "/api/albums",
            json!({"name": "  Trip  ", "description": "d"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (a["name"].as_str(), a["media_count"].as_i64()),
        (Some("Trip"), Some(0))
    );
    assert!(a["created_at"].as_str().unwrap().ends_with('Z'));
    let id = a["id"].as_i64().unwrap();

    // unknown and repeated media are skipped
    let (_, _, a) = f
        .json(
            "POST",
            &format!("/api/albums/{id}/media"),
            json!({"media_ids": [3, 1, 99, 1]}),
        )
        .await;
    assert_eq!(a["media_count"], 2);
    let (_, _, a) = f
        .json(
            "POST",
            &format!("/api/albums/{id}/media"),
            json!({"media_ids": [1]}),
        )
        .await;
    assert_eq!(a["media_count"], 2);

    let (status, _, r) = f
        .json(
            "PATCH",
            &format!("/api/albums/{id}"),
            json!({"cover_media_id": 2}),
        )
        .await;
    assert_eq!(
        (status, r),
        (
            StatusCode::BAD_REQUEST,
            json!({"detail": "Cover media is not part of this album"})
        )
    );
    let (_, _, a) = f
        .json(
            "PATCH",
            &format!("/api/albums/{id}"),
            json!({"cover_media_id": 3, "name": " Renamed "}),
        )
        .await;
    assert_eq!(
        (
            a["name"].as_str(),
            a["cover_thumbnail"].as_str(),
            a["description"].as_str()
        ),
        (Some("Renamed"), Some("media/0/3.jpg"), Some("d"))
    );
    f.exec("UPDATE media SET processing_error = 'broken' WHERE id = 3")
        .await;
    let (_, _, a) = f
        .json(
            "PATCH",
            &format!("/api/albums/{id}"),
            json!({"description": null}),
        )
        .await;
    assert!(a["description"].is_null());
    assert_eq!(a["cover_thumbnail"], "media/0/1.jpg");
    f.exec("UPDATE media SET processing_error = NULL WHERE id = 3")
        .await;
    // the album page: newest capture first
    let (_, _, page) = f.get(&format!("/api/albums/{id}/media")).await;
    assert_eq!(ids(&page), [3, 1]);
    let (status, _, _) = f.get(&format!("/api/albums/{id}/media?limit=0")).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    // removing the cover's media clears the cover
    let (_, _, a) = f
        .send(
            axum::http::Request::delete(format!("/api/albums/{id}/media"))
                .header("content-type", "application/json")
                .body(axum::body::Body::from(
                    json!({"media_ids": [3]}).to_string(),
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(
        (a["media_count"].as_i64(), a["cover_thumbnail"].as_str()),
        (Some(1), Some("media/0/1.jpg"))
    );
    let cover: Option<i64> = sqlx::query_scalar("SELECT cover_media_id FROM album WHERE id = ?")
        .bind(id)
        .fetch_one(&f.state.pool())
        .await
        .unwrap();
    assert_eq!(cover, None);

    let (_, _, list) = f.get("/api/albums").await;
    assert_eq!(list.as_array().unwrap().len(), 1);
    let (_, _, r) = f.delete(&format!("/api/albums/{id}")).await;
    assert_eq!(r, json!({"status": "deleted"}));
    for uri in [
        format!("/api/albums/{id}"),
        format!("/api/albums/{id}/media"),
    ] {
        let (status, _, r) = f.get(&uri).await;
        assert_eq!(
            (status, r),
            (StatusCode::NOT_FOUND, json!({"detail": "Album not found"}))
        );
    }
}

async fn insert_events(f: &common::Fixture) {
    f.exec(
        "INSERT INTO event (id, title, title_is_custom, start_at, end_at, media_count, cover_media_id) VALUES \
         (1, NULL, 0, '2026-01-01 10:00:00.000000', '2026-01-03 10:00:00.000000', 3, NULL), \
         (2, 'Beach', 0, '2026-01-04 10:00:00.000000', '2026-01-04 10:00:00.000000', 1, 4)",
    )
    .await;
    f.exec("INSERT INTO eventmedialink (event_id, media_id) VALUES (1, 1), (1, 2), (1, 3), (2, 4)")
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn events_page_rename_and_convert() {
    let f = fixture().await;
    insert_events(&f).await;
    let (_, _, page) = f.get("/api/events?limit=1").await;
    assert_eq!(ids(&page), [2]);
    assert_eq!(page["items"][0]["cover_thumbnail"], "media/0/4.jpg");
    assert_eq!(page["items"][0]["start_at"], "2026-01-04T10:00:00");
    let cursor = page["next_cursor"].as_str().unwrap().to_string();
    let (_, _, page) = f.get(&format!("/api/events?limit=1&cursor={cursor}")).await;
    assert_eq!(ids(&page), [1]);
    // no cover: the newest capture's thumbnail
    assert_eq!(page["items"][0]["cover_thumbnail"], "media/0/2.jpg");
    // an explicit cover wins while usable; a missing, broken or
    // thumbnail-less one falls back like no cover at all
    f.exec("UPDATE event SET cover_media_id = 1 WHERE id = 1")
        .await;
    let (_, _, page) = f.get(&format!("/api/events?limit=1&cursor={cursor}")).await;
    assert_eq!(page["items"][0]["cover_thumbnail"], "media/0/1.jpg");
    for broken in [
        "missing_since = '2026-03-01 00:00:00.000000'",
        "processing_error = 'broken'",
        "thumbnail_path = ''",
    ] {
        f.exec(&format!("UPDATE media SET {broken} WHERE id = 1"))
            .await;
        let (_, _, page) = f.get(&format!("/api/events?limit=1&cursor={cursor}")).await;
        assert_eq!(
            page["items"][0]["cover_thumbnail"], "media/0/2.jpg",
            "{broken}"
        );
        f.exec(
            "UPDATE media SET missing_since = NULL, processing_error = NULL, \
             thumbnail_path = 'media/0/1.jpg' WHERE id = 1",
        )
        .await;
    }
    f.exec("UPDATE event SET cover_media_id = NULL WHERE id = 1")
        .await;
    let (status, _, _) = f.get("/api/events?limit=101").await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let (_, _, r) = f.json("PATCH", "/api/events/1", json!({"title": ""})).await;
    assert_eq!(r["detail"][0]["type"], "string_too_short");
    let (_, _, e) = f
        .json("PATCH", "/api/events/2", json!({"title": " Sea "}))
        .await;
    assert_eq!(e["title"], "Sea");
    let custom: bool = sqlx::query_scalar("SELECT title_is_custom FROM event WHERE id = 2")
        .fetch_one(&f.state.pool())
        .await
        .unwrap();
    assert!(custom);

    // an untitled event without a name becomes its date range
    let (_, _, a) = f
        .json("POST", "/api/events/1/convert-to-album", json!({}))
        .await;
    assert_eq!(
        (a["name"].as_str(), a["media_count"].as_i64()),
        (Some("2026-01-01 – 2026-01-03"), Some(3))
    );
    let (_, _, a) = f
        .json(
            "POST",
            "/api/events/2/convert-to-album",
            json!({"name": ""}),
        )
        .await;
    assert_eq!(
        (a["name"].as_str(), a["cover_thumbnail"].as_str()),
        (Some("Sea"), Some("media/0/4.jpg"))
    );
    let (_, _, page) = f.get("/api/events").await;
    assert_eq!(page["items"], json!([]));
    for uri in ["/api/events/1", "/api/events/1/media"] {
        let (status, _, r) = f.get(uri).await;
        assert_eq!(
            (status, r),
            (StatusCode::NOT_FOUND, json!({"detail": "Event not found"}))
        );
    }
    let (status, _, _) = f
        .json("POST", "/api/events/1/convert-to-album", json!({}))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread")]
async fn places_group_unknown_countries() {
    let f = fixture().await;
    f.exec("UPDATE exifdata SET city = 'Kyoto', country = 'JP' WHERE media_id = 1")
        .await;
    f.exec(
        "INSERT INTO exifdata (media_id, city, country, location_set_manually, extracted) VALUES \
         (2, 'Kyoto', 'JP', 0, 1), (3, 'Kyoto', NULL, 0, 1), (4, 'Paris', 'FR', 0, 1)",
    )
    .await;
    let (_, _, r) = f.get("/api/places").await;
    assert_eq!(
        r,
        json!([
            {"country": "JP", "count": 2, "cities": [
                {"city": "Kyoto", "count": 2, "cover_thumbnail": "media/0/2.jpg"}]},
            {"country": "Unknown", "count": 1, "cities": [
                {"city": "Kyoto", "count": 1, "cover_thumbnail": "media/0/3.jpg"}]},
            {"country": "FR", "count": 1, "cities": [
                {"city": "Paris", "count": 1, "cover_thumbnail": "media/0/4.jpg"}]}
        ])
    );
    let (_, _, page) = f.get("/api/places/media?city=Kyoto").await;
    assert_eq!(ids(&page), [2, 3, 1]);
    let (_, _, page) = f.get("/api/places/media?city=Kyoto&country=JP").await;
    assert_eq!(ids(&page), [2, 1]);
    let (_, _, page) = f.get("/api/places/media?city=Kyoto&country=Unknown").await;
    assert_eq!(ids(&page), [3]);
    let (status, _, r) = f.get("/api/places/media").await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(r["detail"][0]["loc"], json!(["query", "city"]));
}
