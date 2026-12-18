//! P4-5: the `/api/person` and `/api/faces` routes on the test library.
//! The contract tool checks them against the Python recordings; these pin
//! what the recordings leave out (validation of embedded bodies and list
//! queries, sort orders, the timeline's yearly events, filters, guards and
//! the name cache, F149).
//!
//! `cargo test -p omoide-server --features load-dynamic`

mod common;

use axum::http::StatusCode;
use common::{fixture, ids};
use serde_json::{Value, json};

fn kinds(r: &Value) -> Vec<(String, Value)> {
    r["detail"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["type"].as_str().unwrap().to_string(), e["loc"].clone()))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn embedded_bodies_and_list_queries_validate_like_fastapi() {
    let f = fixture().await;
    // an empty body has no fields: only the required one is missing
    let (status, _, r) = f.json("POST", "/api/faces/create_person", json!({})).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(r["detail"][0]["input"], Value::Null);
    assert_eq!(kinds(&r), [("missing".into(), json!(["body", "face_ids"]))]);
    // a body that is not an object: every field is missing
    let (_, _, r) = f.json("POST", "/api/faces/create_person", json!([1])).await;
    assert_eq!(
        kinds(&r),
        [
            ("missing".into(), json!(["body", "face_ids"])),
            ("missing".into(), json!(["body", "name"]))
        ]
    );
    let (_, _, r) = f
        .json(
            "POST",
            "/api/faces/create_person",
            json!({"face_ids": [1, "x", 2.5], "name": 5}),
        )
        .await;
    assert_eq!(
        kinds(&r),
        [
            ("int_parsing".into(), json!(["body", "face_ids", 1])),
            ("int_from_float".into(), json!(["body", "face_ids", 2])),
            ("string_type".into(), json!(["body", "name"]))
        ]
    );
    let (_, _, r) = f
        .json("POST", "/api/faces/detach", json!({"face_ids": 5}))
        .await;
    assert_eq!(
        kinds(&r),
        [("list_type".into(), json!(["body", "face_ids"]))]
    );
    // a required list query parameter
    let (status, _, r) = f.delete("/api/faces/").await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        kinds(&r),
        [("missing".into(), json!(["query", "face_ids"]))]
    );
    let (_, _, r) = f.delete("/api/faces/?face_ids=1&face_ids=x").await;
    assert_eq!(
        kinds(&r),
        [("int_parsing".into(), json!(["query", "face_ids", 1]))]
    );
    // empty and unknown faces
    let (status, _, r) = f
        .json("POST", "/api/faces/create_person", json!({"face_ids": []}))
        .await;
    assert_eq!(
        (status, r["detail"].clone()),
        (StatusCode::BAD_REQUEST, json!("No face IDs provided"))
    );
    let (status, _, r) = f
        .json(
            "POST",
            "/api/faces/create_person",
            json!({"face_ids": [99]}),
        )
        .await;
    assert_eq!(
        (status, r["detail"].clone()),
        (StatusCode::NOT_FOUND, json!("No valid faces found"))
    );
    // a literal sort and a bounded limit
    let (_, _, r) = f.get("/api/person/?sort=name&limit=x").await;
    assert_eq!(
        kinds(&r),
        [
            ("literal_error".into(), json!(["query", "sort"])),
            ("int_parsing".into(), json!(["query", "limit"]))
        ]
    );
    let (_, _, r) = f.get("/api/person/5/suggest-faces?limit=301").await;
    assert_eq!(
        kinds(&r),
        [("less_than_equal".into(), json!(["query", "limit"]))]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn faces_create_assign_detach_and_delete() {
    let f = fixture().await;
    let thumbs = f.state.settings().general.thumb_dir();
    std::fs::create_dir_all(thumbs.join("faces")).unwrap();
    std::fs::write(thumbs.join("faces/12.jpg"), b"x").unwrap();

    // The orphan becomes a new person and the response includes the saved name.
    let (status, _, r) = f
        .json(
            "POST",
            "/api/faces/create_person",
            json!({"face_ids": [12, 12], "name": "Cy"}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let cy = r["id"].as_i64().unwrap();
    assert_eq!(r["name"], "Cy");
    let (_, _, r) = f.get(&format!("/api/person/{cy}")).await;
    assert_eq!(r["name"], "Cy");
    assert_eq!(r["profile_face_id"], 12);
    assert_eq!(r["appearance_count"], 1);
    // found by name at once (F149)
    let (_, _, r) = f.get("/api/search/combined?query=cy").await;
    assert_eq!(r["persons"][0]["id"], cy);
    let (_, _, r) = f.get("/api/faces/orphans").await;
    assert_eq!(r, json!({"items": [], "next_cursor": null}));

    // moving Ann's only face to Cy removes Ann
    let (status, _, _) = f
        .json(
            "POST",
            "/api/faces/assign",
            json!({"person_id": cy, "face_ids": [11, 404]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = f.get("/api/person/5").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (_, _, r) = f.get(&format!("/api/person/{cy}/faces")).await;
    assert_eq!(ids(&r), [12, 11]);
    let (_, _, r) = f.get(&format!("/api/person/{cy}/faces?media_id=2")).await;
    assert_eq!(r["next_cursor"], Value::Null);
    assert_eq!(ids(&r).len(), 2);

    // detaching one face keeps Cy; deleting the last removes the person
    // and the thumbnail
    let (_, _, r) = f
        .json("POST", "/api/faces/detach", json!({"face_ids": [11]}))
        .await;
    assert_eq!(r["message"], "Faces detached successfully");
    let (_, _, r) = f.get(&format!("/api/person/{cy}")).await;
    assert_eq!(r["profile_face_id"], 12);
    let (_, _, r) = f.delete("/api/faces/?face_ids=12").await;
    assert_eq!(r["message"], "Faces deleted successfully");
    assert!(!thumbs.join("faces/12.jpg").exists());
    let (status, _, _) = f.get(&format!("/api/person/{cy}")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (_, _, r) = f.get("/api/faces/orphans?limit=1").await;
    assert_eq!(ids(&r), [11]);
    assert!(r["next_cursor"].is_string());

    // a thumbnail that cannot be removed doesn't hide the committed deletion
    std::fs::create_dir_all(thumbs.join("faces/11.jpg/locked")).unwrap();
    let (status, _, r) = f.delete("/api/faces/?face_ids=11").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        r,
        json!({
            "message": "Faces deleted. Some thumbnails could not be removed.",
            "thumbnail_cleanup_failures": 1,
        })
    );
    let (_, _, r) = f.get("/api/faces/orphans").await;
    assert!(!ids(&r).contains(&11));
}

#[tokio::test(flavor = "multi_thread")]
async fn listing_sorts_and_rename() {
    let f = fixture().await;
    f.exec(
        "INSERT INTO person (id, name, views, is_favorite, appearance_count) VALUES \
         (6, '  ', 9, 1, 3), (7, 'bea', 1, 0, 0), (8, NULL, 0, 0, 2)",
    )
    .await;
    let order = |sort: &'static str| {
        let f = &f;
        async move { ids(&f.get(&format!("/api/person/?sort={sort}")).await.2) }
    };
    assert_eq!(order("appearances_desc").await, [6, 8, 5, 7]);
    assert_eq!(order("appearances_asc").await, [7, 5, 8, 6]);
    // unnamed (blank) persons last in both directions
    assert_eq!(order("name_asc").await, [5, 7, 6, 8]);
    assert_eq!(order("name_desc").await, [7, 5, 8, 6]);
    assert_eq!(order("views_desc").await, [6, 7, 8, 5]);
    assert_eq!(order("favorites").await, [6, 8, 5, 7]);
    assert_eq!(order("oldest").await, [5, 6, 7, 8]);
    // keyset pages follow the order
    let (_, _, r) = f.get("/api/person/?sort=name_asc&limit=2").await;
    assert_eq!(ids(&r), [5, 7]);
    let cursor = r["next_cursor"].as_str().unwrap().to_string();
    let (_, _, r) = f
        .get(&format!(
            "/api/person/?sort=name_asc&limit=2&cursor={cursor}"
        ))
        .await;
    assert_eq!(ids(&r), [6, 8]);
    let (status, _, _) = f
        .get(&format!("/api/person/?sort=newest&cursor={cursor}"))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // all terms must match
    let (_, _, r) = f.get("/api/person/?name=%20A%20n%20").await;
    assert_eq!(ids(&r), [5]);

    // a rename is searchable at once (F149); an unset field stays
    let (_, _, r) = f
        .json("PATCH", "/api/person/5", json!({"name": "Zoe"}))
        .await;
    assert_eq!(
        (r["name"].clone(), r["profile_face_id"].clone()),
        (json!("Zoe"), json!(11))
    );
    let (_, _, r) = f.get("/api/search/combined?query=zoe").await;
    assert_eq!(r["persons"][0]["id"], 5);
    let (_, _, r) = f
        .json("PATCH", "/api/person/5", json!({"profile_face_id": null}))
        .await;
    assert_eq!(
        (r["name"].clone(), r["profile_face_id"].clone()),
        (json!("Zoe"), Value::Null)
    );
    let (status, _, _) = f.json("PATCH", "/api/person/99", json!({})).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread")]
async fn dangling_profile_face_heals_unless_presenting() {
    let f = fixture().await;
    {
        // a profile face deleted behind the app's back
        let mut c = f.state.pool().acquire().await.unwrap();
        for sql in [
            "PRAGMA foreign_keys = OFF",
            "UPDATE person SET profile_face_id = 999 WHERE id = 5",
            "PRAGMA foreign_keys = ON",
        ] {
            sqlx::query(sql).execute(&mut *c).await.unwrap();
        }
    }
    let mut s = (*f.state.settings()).clone();
    s.general.presentation_mode = true;
    f.state.set_settings(s.clone());
    let (_, _, r) = f.get("/api/person/5").await;
    assert_eq!(
        (r["profile_face"].clone(), r["profile_face_id"].clone()),
        (Value::Null, Value::Null)
    );
    let stored: Option<i64> = sqlx::query_scalar("SELECT profile_face_id FROM person WHERE id = 5")
        .fetch_one(&f.state.pool())
        .await
        .unwrap();
    assert_eq!(stored, Some(999));
    s.general.presentation_mode = false;
    f.state.set_settings(s);
    f.get("/api/person/5").await;
    let stored: Option<i64> = sqlx::query_scalar("SELECT profile_face_id FROM person WHERE id = 5")
        .fetch_one(&f.state.pool())
        .await
        .unwrap();
    assert_eq!(stored, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn timeline_with_yearly_events() {
    let f = fixture().await;
    // event dates: a datetime at midnight is a date; any other time is not
    let (status, _, r) = f
        .json(
            "POST",
            "/api/person/5/events",
            json!({"title": "Trip", "event_date": "2026-01-01T00:00:00"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(r["event_date"], "2026-01-01");
    let trip = r["id"].as_i64().unwrap();
    let (_, _, r) = f
        .json(
            "POST",
            "/api/person/5/events",
            json!({"title": "x", "event_date": "2026-01-01 10:00"}),
        )
        .await;
    assert_eq!(
        kinds(&r),
        [(
            "date_from_datetime_inexact".into(),
            json!(["body", "event_date"])
        )]
    );
    let (_, _, r) = f
        .json(
            "POST",
            "/api/person/5/events",
            json!({"title": 1, "event_date": "2026-02-30"}),
        )
        .await;
    assert_eq!(
        r["detail"][1]["msg"],
        "Input should be a valid date or datetime, day value is outside expected range"
    );
    for (title, date) in [("Birthday", "2020-01-02"), ("Leap", "2024-02-29")] {
        f.json(
            "POST",
            "/api/person/5/events",
            json!({"title": title, "event_date": date, "recurrence": "yearly"}),
        )
        .await;
    }
    // media 2 (2026-01-03), the birthday repeated into 2026, the trip;
    // February 29 has no 2026 date
    let (_, _, r) = f.get("/api/person/5/timeline").await;
    let summary: Vec<(Value, Value)> = r["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| (i["type"].clone(), i["date"].clone()))
        .collect();
    assert_eq!(
        summary,
        [
            (json!("media"), json!("2026-01-03")),
            (json!("event"), json!("2026-01-02")),
            (json!("event"), json!("2026-01-01")),
        ]
    );
    assert_eq!(r["items"][1]["event"]["title"], "Birthday");
    assert!(
        r["items"][0]["items"]["inserted_at"]
            .as_str()
            .unwrap()
            .ends_with('Z')
    );
    assert_eq!(r["next_cursor"], Value::Null);
    // New cursors retain the exact row within a day.
    let (_, _, r) = f.get("/api/person/5/timeline?limit=1").await;
    assert_eq!(r["next_cursor"], "v1|2026-01-03|media|2");
    let (_, _, r) = f
        .get("/api/person/5/timeline?limit=1&cursor=20260103")
        .await;
    assert_eq!(r["items"][0]["event"]["title"], "Birthday");
    let (status, _, r) = f.get("/api/person/5/timeline?cursor=yesterday").await;
    assert_eq!(
        (status, r["detail"].clone()),
        (
            StatusCode::BAD_REQUEST,
            json!("Invalid cursor format. Use YYYY-MM-DD.")
        )
    );

    // updates change only what the body sets; deletes always answer 204
    let (_, _, r) = f
        .json(
            "PUT",
            &format!("/api/person/5/events/{trip}"),
            json!({"description": "d"}),
        )
        .await;
    assert_eq!(
        (r["title"].clone(), r["description"].clone()),
        (json!("Trip"), json!("d"))
    );
    let (status, _, _) = f
        .json("PUT", &format!("/api/person/6/events/{trip}"), json!({}))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = f.delete("/api/person/5/events/999").await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _, _) = f.delete("/api/person/999/events/999").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

async fn timeline_pages(f: &common::Fixture, limit: usize) -> Vec<Value> {
    let mut items = Vec::new();
    let mut cursor = None::<String>;
    let mut seen = std::collections::HashSet::new();
    for _ in 0..1000 {
        let mut query = form_urlencoded::Serializer::new(String::new());
        query.append_pair("limit", &limit.to_string());
        if let Some(cursor) = &cursor {
            query.append_pair("cursor", cursor);
        }
        let (status, _, page) = f
            .get(&format!("/api/person/5/timeline?{}", query.finish()))
            .await;
        assert_eq!(status, StatusCode::OK, "{page}");
        let entries = page["items"].as_array().unwrap();
        assert!(entries.len() <= limit);
        items.extend(entries.iter().cloned());
        cursor = page["next_cursor"].as_str().map(str::to_owned);
        if let Some(cursor) = &cursor {
            assert!(!entries.is_empty());
            assert!(seen.insert(cursor.clone()), "repeated timeline cursor");
        } else {
            return items;
        }
    }
    panic!("timeline did not terminate");
}

#[tokio::test(flavor = "multi_thread")]
async fn timeline_same_day_media_and_events_page_without_loss_or_duplicates() {
    let f = fixture().await;
    // More than two UI pages of media; repeated face + manual links must still
    // produce one appearance. Event IDs deliberately overlap media IDs.
    f.exec("UPDATE media SET created_at = '2026-01-03 10:00:00.000000' WHERE id = 2")
        .await;
    for id in 100..=304 {
        f.exec(&format!(
            "INSERT INTO media (id, path, filename, size, inserted_at, created_at, views, \
             is_favorite, faces_extracted, embeddings_created, ran_auto_tagging, extracted_scenes, missing_confirmed) \
             VALUES ({id}, 'synthetic/{id}.jpg', '{id}.jpg', 10, '2026-01-01 00:00:00.000000', \
             '2026-01-03 12:00:00.000000', 0, 0, 1, 1, 1, 1, 0)"
        )).await;
        f.exec(&format!("INSERT INTO personmedialink(person_id, media_id, created_at) VALUES (5, {id}, '2026-01-01 00:00:00.000000')")).await;
    }
    f.exec("INSERT INTO personmedialink(person_id, media_id, created_at) VALUES (5, 2, '2026-01-01 00:00:00.000000')").await;
    f.exec(
        "INSERT INTO timelineevent(id,person_id,title,event_date,recurrence) VALUES \
        (2,5,'One-time A','2026-01-03',NULL), (3,5,'One-time B','2026-01-03',NULL), \
        (4,5,'Yearly A','2020-01-03','yearly'), (5,5,'Yearly B','2020-01-03','yearly'), \
        (6,5,'Older','2026-01-01',NULL)",
    )
    .await;
    let all = timeline_pages(&f, 1000).await;
    assert_eq!(all.len(), 211); // 206 media + 5 events
    assert_eq!(all[0]["items"]["id"], 304);
    assert_eq!(all[205]["items"]["id"], 2);
    assert_eq!(all[206]["event"]["id"], 5);
    assert_eq!(all.last().unwrap()["event"]["title"], "Older");
    for limit in [1, 2, 5, 100] {
        assert_eq!(timeline_pages(&f, limit).await, all, "page size {limit}");
    }
    for cursor in ["2026-01-03", "20260103", "2026-W01-6"] {
        let (_, _, page) = f
            .get(&format!("/api/person/5/timeline?cursor={cursor}"))
            .await;
        assert_eq!(page["items"].as_array().unwrap().len(), 1);
        assert_eq!(page["items"][0]["event"]["title"], "Older");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn timeline_yearly_occurrences_fill_gaps_and_skip_invalid_leap_days() {
    let f = fixture().await;
    f.exec("UPDATE media SET created_at = '2028-03-01 00:00:00.000000' WHERE id = 2")
        .await;
    f.exec(
        "INSERT INTO timelineevent(id,person_id,title,event_date,recurrence) VALUES \
        (1,5,'Range start','2023-01-01',NULL), (2,5,'Birthday','2000-01-02','yearly'), \
        (3,5,'Leap','2000-02-29','yearly')",
    )
    .await;
    let all = timeline_pages(&f, 1000).await;
    assert_eq!(all.len(), 10); // 2 anchors + 6 birthdays + 2 leap days
    let leap_dates: Vec<_> = all
        .iter()
        .filter(|v| v["event"]["title"] == "Leap")
        .map(|v| v["date"].clone())
        .collect();
    assert_eq!(leap_dates, [json!("2028-02-29"), json!("2024-02-29")]);
    for item in &all {
        if item["type"] == "event" {
            assert_eq!(item["date"], item["event"]["event_date"]);
        }
    }
    assert_eq!(timeline_pages(&f, 1).await, all);
    assert_eq!(timeline_pages(&f, 3).await, all);
}

#[tokio::test(flavor = "multi_thread")]
async fn timeline_keyset_survives_deleting_the_cursor_row_and_rejects_invalid_cursors() {
    let f = fixture().await;
    f.exec("INSERT INTO personmedialink(person_id,media_id,created_at) VALUES \
        (5,1,'2026-01-01 00:00:00.000000'), (5,3,'2026-01-01 00:00:00.000000'), (5,4,'2026-01-01 00:00:00.000000')").await;
    f.exec("UPDATE media SET created_at = '2026-01-01 10:00:00.000000'")
        .await;
    let (_, _, first) = f.get("/api/person/5/timeline?limit=2").await;
    assert_eq!(first["next_cursor"], "v1|2026-01-01|media|3");
    f.exec("DELETE FROM personmedialink WHERE media_id=3; DELETE FROM media WHERE id=3")
        .await;
    // A row inserted before the cursor must not shift the remaining rows.
    f.exec("INSERT INTO timelineevent(id,person_id,title,event_date) VALUES (99,5,'Newer','2026-01-02')").await;
    let (_, _, next) = f
        .get("/api/person/5/timeline?limit=2&cursor=v1%7C2026-01-01%7Cmedia%7C3")
        .await;
    let remaining: Vec<_> = next["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["items"]["id"].clone())
        .collect();
    assert_eq!(remaining, [json!(2), json!(1)]);
    assert_eq!(next["next_cursor"], Value::Null);
    for cursor in [
        "v1|2026-02-30|media|2",
        "v1|20260101|media|2",
        "v1|2026-01-01|other|2",
        "v1|2026-01-01|media|x",
        "v1|2026-01-01|media|2|extra",
        "v2|2026-01-01|media|2",
    ] {
        let query = form_urlencoded::Serializer::new(String::new())
            .append_pair("cursor", cursor)
            .finish();
        let (status, _, _) = f.get(&format!("/api/person/5/timeline?{query}")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{cursor}");
    }
    let (_, _, empty) = f.get("/api/person/999/timeline?limit=1").await;
    assert_eq!(empty, json!({"items":[],"next_cursor":null}));
}

#[tokio::test(flavor = "multi_thread")]
async fn appearances_links_and_filters() {
    let f = fixture().await;
    f.exec("INSERT INTO person (id, name, views, is_favorite, appearance_count) VALUES (6, 'Bo', 0, 0, 0)")
        .await;
    // a manual link; a media where Ann has a face only drops a link
    let (_, _, r) = f
        .json("POST", "/api/person/5/media", json!({"media_id": 3}))
        .await;
    assert_eq!(r, json!({"person_id": 5, "media_id": 3, "added": true}));
    let (_, _, r) = f
        .json("POST", "/api/person/5/media", json!({"media_id": 3}))
        .await;
    assert_eq!(r["added"], false);
    let (_, _, r) = f
        .json("POST", "/api/person/5/media", json!({"media_id": 2}))
        .await;
    assert_eq!(r["added"], false);
    let (status, _, r) = f
        .json("POST", "/api/person/5/media", json!({"media_id": 99}))
        .await;
    assert_eq!(
        (status, r["detail"].clone()),
        (StatusCode::NOT_FOUND, json!("Media not found"))
    );
    f.json("POST", "/api/person/6/media", json!({"media_id": 3}))
        .await;

    // newest capture first; tags and co-persons narrow it down
    let (_, _, r) = f.get("/api/person/5/media-appearances").await;
    assert_eq!(ids(&r), [2, 3]);
    assert_eq!(r["items"][0]["thumbnail_path"], "media/0/2.jpg");
    let (_, _, r) = f
        .get("/api/person/5/media-appearances?tags=spring&tags=x")
        .await;
    assert_eq!(ids(&r), [2]);
    let (_, _, r) = f
        .get("/api/person/5/media-appearances?with_person_ids=6&with_person_ids=5")
        .await;
    assert_eq!(ids(&r), [3]);
    let (_, _, r) = f.get("/api/person/5").await;
    assert_eq!(r["appearance_count"], 2);
    let (_, _, r) = f.get("/api/person/5/faces?sort_by=date_asc&limit=1").await;
    assert_eq!(ids(&r), [11]);

    // detaching the linked media keeps Ann (she still has a face)
    let (_, _, r) = f
        .json("POST", "/api/person/5/media/3/detach", json!(null))
        .await;
    assert_eq!(r["message"], "Media detached from person");
    let (_, _, r) = f.get("/api/person/5/media-appearances").await;
    assert_eq!(ids(&r), [2]);
    // without centroids there are no suggestions or similar persons
    let (_, _, r) = f.get("/api/person/5/suggest-faces").await;
    assert_eq!(r, json!([]));
    let (_, _, r) = f.get("/api/person/5/similarities").await;
    assert_eq!(r, json!([]));
}

#[tokio::test(flavor = "multi_thread")]
async fn merges_deletes_and_export_guard() {
    let f = fixture().await;
    f.exec("INSERT INTO person (id, name, views, is_favorite, appearance_count) VALUES (6, NULL, 0, 1, 0)")
        .await;
    f.json("POST", "/api/person/6/media", json!({"media_id": 1}))
        .await;
    let (status, _, r) = f
        .json(
            "POST",
            "/api/person/merge",
            json!({"source_id": 5, "target_id": 5}),
        )
        .await;
    assert_eq!(
        (status, r["detail"].clone()),
        (
            StatusCode::BAD_REQUEST,
            json!("source_id and target_id must differ")
        )
    );
    let (status, _, r) = f
        .json(
            "POST",
            "/api/person/merge",
            json!({"source_id": 5, "target_id": 99}),
        )
        .await;
    assert_eq!(
        (status, r["detail"].clone()),
        (
            StatusCode::NOT_FOUND,
            json!("Source or target person not found")
        )
    );
    // the unnamed target inherits name and keeps the favorite flag
    let (_, _, r) = f
        .json(
            "POST",
            "/api/person/6/merge-multiple",
            json!({"source_ids": [6, 5, 5, 99]}),
        )
        .await;
    assert_eq!(r, json!({"merged_ids": [5], "skipped_ids": [6, 99]}));
    let (_, _, r) = f.get("/api/person/6").await;
    assert_eq!(
        (
            r["name"].clone(),
            r["is_favorite"].clone(),
            r["appearance_count"].clone()
        ),
        (json!("Ann"), json!(true), json!(2))
    );
    let (_, _, r) = f.get("/api/search/combined?query=ann").await;
    assert_eq!(r["persons"][0]["id"], 6);

    // exporting needs the desktop app or a local session
    let (status, _, r) = f
        .json(
            "POST",
            "/api/person/6/export-media",
            json!({"destination_path": ".", "mode": "copy"}),
        )
        .await;
    assert_eq!(
        (status, r["detail"].clone()),
        (
            StatusCode::BAD_REQUEST,
            json!("Exporting media is only allowed in the desktop app or local session.")
        )
    );
    let (_, _, r) = f
        .json(
            "POST",
            "/api/person/6/export-media",
            json!({"destination_path": ".", "mode": "zip"}),
        )
        .await;
    assert_eq!(
        kinds(&r),
        [("literal_error".into(), json!(["body", "mode"]))]
    );

    let (_, _, r) = f
        .json(
            "POST",
            "/api/person/bulk-delete",
            json!({"person_ids": [6, 6, 99]}),
        )
        .await;
    assert_eq!(r, json!({"deleted_ids": [6], "skipped_ids": [99]}));
    let (status, _, _) = f.delete("/api/person/6").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (_, _, r) = f.get("/api/faces/orphans").await;
    assert_eq!(ids(&r), [12, 11]);
    // (the name search alone: `/combined` would fall back to CLIP)
    let (_, _, r) = f.get("/api/search/person?query=ann").await;
    assert_eq!(r["items"], json!([]));
}

#[tokio::test(flavor = "multi_thread")]
async fn relationship_graph() {
    let f = fixture().await;
    f.exec(
        "INSERT INTO person (id, name, views, is_favorite, appearance_count) VALUES \
         (6, 'Bo', 0, 0, 0), (7, 'Cy', 0, 0, 0), (8, 'Di', 0, 0, 0)",
    )
    .await;
    f.exec(
        "INSERT INTO person_relationship (person_a_id, person_b_id, coappearance_count, updated_at) \
         VALUES (5, 6, 3, '2026-01-01 00:00:00'), (5, 7, 1, '2026-01-01 00:00:00'), \
         (6, 8, 2, '2026-01-01 00:00:00'), (7, 8, 0, '2026-01-01 00:00:00')",
    )
    .await;
    let (_, _, r) = f.get("/api/person/5/relationships?depth=1").await;
    assert_eq!(r["root_id"], 5);
    assert_eq!(r["max_depth"], 1);
    let nodes: Vec<(i64, i64)> = r["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| (n["id"].as_i64().unwrap(), n["depth"].as_i64().unwrap()))
        .collect();
    assert_eq!(nodes, [(5, 0), (6, 1), (7, 1)]);
    assert_eq!(r["nodes"][0]["profile_thumbnail"], "faces/11.jpg");
    assert_eq!(
        r["edges"],
        json!([{"source": 5, "target": 6, "weight": 3}, {"source": 5, "target": 7, "weight": 1}])
    );
    let (_, _, r) = f.get("/api/person/5/relationships?max_nodes=2").await;
    assert_eq!(r["nodes"].as_array().unwrap().len(), 2);
    let (_, _, r) = f.get("/api/person/5/relationships").await;
    assert_eq!(r["nodes"][3]["id"], 8);
    assert_eq!(r["nodes"][3]["depth"], 2);
    let (status, _, _) = f.get("/api/person/9/relationships").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread")]
async fn appearance_filters_and_order_apply_before_paging() {
    let f = fixture().await;
    f.exec("INSERT INTO personmedialink (person_id, media_id, created_at) VALUES (5,1,'2026-01-01'),(5,3,'2026-01-01'),(5,4,'2026-01-01')").await;
    f.exec("UPDATE media SET width=2000,height=1000,size=100,filename='A.JPG',is_favorite=1 WHERE id=1").await;
    f.exec("UPDATE media SET width=1000,height=2000,size=200,filename='B.png' WHERE id=2")
        .await;
    f.exec("UPDATE media SET width=100,height=100,size=300,filename='C.jpg.bak' WHERE id=3")
        .await;
    f.exec("UPDATE media SET filename='clip.mp4' WHERE id=4")
        .await;
    let url = "/api/person/5/media-appearances";
    let query = format!(
        "{url}?sort=resolution_desc&format=.jpg,PNG&min_pixels=2000000&max_pixels=2000000&min_bytes=100&max_bytes=200&limit=1"
    );
    let first = f.get(&query).await.2;
    assert_eq!(ids(&first), [2]);
    let cursor = first["next_cursor"].as_str().unwrap();
    let second = f.get(&format!("{query}&cursor={cursor}")).await.2;
    assert_eq!(ids(&second), [1]);
    assert_eq!(second["items"][0]["is_favorite"], true);
    for change in ["sort=size_asc", "min_bytes=101", "tags=spring"] {
        assert_eq!(
            f.get(&format!("{query}&{change}&cursor={cursor}")).await.0,
            StatusCode::BAD_REQUEST
        );
    }
    for (filter, expected) in [
        ("media_type=image&sort=size_desc", vec![3, 2, 1]),
        ("media_type=video&min_duration=1", vec![4]),
        ("format=jpg", vec![1]),
        ("format=png&tags=spring&orientation=portrait", vec![2]),
        ("favorite=true&filename=A.&max_bytes=100", vec![1]),
    ] {
        assert_eq!(
            ids(&f.get(&format!("{url}?{filter}")).await.2),
            expected,
            "{filter}"
        );
    }
    for filter in [
        "min_bytes=-1",
        "min_bytes=2&max_bytes=1",
        "format=*",
        "sort=unknown",
        "media_type=other",
    ] {
        assert!(f.get(&format!("{url}?{filter}")).await.0.is_client_error());
    }
}

/// Every unassigned face across all pages of `/api/faces/orphans`.
async fn orphan_pages(f: &common::Fixture, sort_by: Option<&str>, limit: usize) -> Vec<i64> {
    let mut items = Vec::new();
    let mut cursor = None::<String>;
    let mut seen = std::collections::HashSet::new();
    for _ in 0..1000 {
        let mut query = form_urlencoded::Serializer::new(String::new());
        query.append_pair("limit", &limit.to_string());
        if let Some(sort_by) = sort_by {
            query.append_pair("sort_by", sort_by);
        }
        if let Some(cursor) = &cursor {
            query.append_pair("cursor", cursor);
        }
        let (status, _, page) = f
            .get(&format!("/api/faces/orphans?{}", query.finish()))
            .await;
        assert_eq!(status, StatusCode::OK, "{page}");
        let page_ids = ids(&page);
        assert!(page_ids.len() <= limit);
        let page_ids_empty = page_ids.is_empty();
        items.extend(page_ids);
        cursor = page["next_cursor"].as_str().map(str::to_owned);
        match &cursor {
            Some(cursor) => {
                assert!(!page_ids_empty, "cursor after an empty page");
                assert!(seen.insert(cursor.clone()), "repeated orphans cursor");
            }
            None => return items,
        }
    }
    panic!("orphans did not terminate");
}

#[tokio::test(flavor = "multi_thread")]
async fn orphans_sort_by_capture_date_across_pages() {
    let f = fixture().await;
    // Unassigned faces whose IDs don't follow capture order. Media 1 to 4
    // were captured on 1, 3, 2 and 4 January; 21 and 24 share media 3, so
    // the face ID breaks the tie. Face 25 belongs to Ann and never shows.
    f.exec(
        "INSERT INTO face (id, media_id, person_id, thumbnail_path, bbox) VALUES \
         (21, 3, NULL, 'faces/21.jpg', '[1, 2, 3, 4]'), \
         (22, 1, NULL, 'faces/22.jpg', '[1, 2, 3, 4]'), \
         (23, 4, NULL, 'faces/23.jpg', '[1, 2, 3, 4]'), \
         (24, 3, NULL, 'faces/24.jpg', '[5, 6, 7, 8]'), \
         (25, 1, 5, 'faces/25.jpg', '[5, 6, 7, 8]')",
    )
    .await;
    let newest_added = [24, 23, 22, 21, 12];
    let newest_photo = [23, 12, 24, 21, 22];
    let oldest_photo = [22, 21, 24, 12, 23];
    for limit in [1, 2, 48] {
        assert_eq!(orphan_pages(&f, None, limit).await, newest_added);
        assert_eq!(orphan_pages(&f, Some("id_desc"), limit).await, newest_added);
        assert_eq!(
            orphan_pages(&f, Some("date_desc"), limit).await,
            newest_photo
        );
        assert_eq!(
            orphan_pages(&f, Some("date_asc"), limit).await,
            oldest_photo
        );
        // unknown orders keep the default, like a person's faces
        assert_eq!(
            orphan_pages(&f, Some("sideways"), limit).await,
            newest_added
        );
    }

    // a cursor only continues the order it came from; the default order
    // keeps the untagged cursors of the Python API, so `id_desc` shares them
    let next = |query: &'static str| {
        let f = &f;
        async move {
            let (_, _, page) = f.get(&format!("/api/faces/orphans?limit=1{query}")).await;
            page["next_cursor"].as_str().unwrap().to_owned()
        }
    };
    let status = |sort_by: Option<&'static str>, cursor: String| {
        let f = &f;
        async move {
            let mut query = form_urlencoded::Serializer::new(String::new());
            if let Some(sort_by) = sort_by {
                query.append_pair("sort_by", sort_by);
            }
            query.append_pair("cursor", &cursor);
            let (status, _, page) = f
                .get(&format!("/api/faces/orphans?{}", query.finish()))
                .await;
            let found = if status == StatusCode::OK {
                ids(&page)
            } else {
                Vec::new()
            };
            (status, found)
        }
    };
    let bad = StatusCode::BAD_REQUEST;
    assert_eq!(
        status(Some("date_desc"), next("&sort_by=date_asc").await)
            .await
            .0,
        bad
    );
    assert_eq!(status(Some("date_desc"), next("").await).await.0, bad);
    assert_eq!(status(None, next("&sort_by=date_desc").await).await.0, bad);
    assert_eq!(
        status(Some("id_desc"), next("").await).await,
        (StatusCode::OK, newest_added[1..].to_vec())
    );
}
