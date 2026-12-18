//! P4-4: the `/api/search` routes on the test library. The contract tool
//! checks the CLIP paths against the Python recordings; these pin the paths
//! that need no model (filename and person-only search, name search,
//! validation and upload errors).
//!
//! `cargo test -p omoide-server --features load-dynamic`

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use common::{Reply, fixture};
use serde_json::{Value, json};

fn media_ids(v: &Value) -> Vec<i64> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_i64().unwrap())
        .collect()
}

async fn upload(f: &common::Fixture, uri: &str, content_type: &str, body: Vec<u8>) -> Reply {
    f.send(
        Request::post(uri)
            .header(header::CONTENT_TYPE, content_type)
            .body(Body::from(body))
            .unwrap(),
    )
    .await
}

fn file_part(name_params: &str, data: &[u8]) -> Vec<u8> {
    let mut body =
        format!("--zzz\r\nContent-Disposition: form-data; {name_params}\r\n\r\n").into_bytes();
    body.extend_from_slice(data);
    body.extend_from_slice(b"\r\n--zzz--\r\n");
    body
}

const MP: &str = "multipart/form-data; boundary=zzz";

#[tokio::test(flavor = "multi_thread")]
async fn filename_and_tag_pages_are_bounded_and_complete() {
    let f = fixture().await;
    f.exec("UPDATE media SET filename = CASE id WHEN 4 THEN 'trip.other.jpg' ELSE 'Trip.JPG' END")
        .await;
    f.exec("INSERT INTO tag (id, name) VALUES (8, 'spring break'), (9, 'spring rolls')")
        .await;
    for (url, field, expected) in [
        (
            "/api/search/combined?query=trip&order_by=date&limit=1",
            "media",
            vec![3, 2, 1],
        ),
        (
            "/api/search/tags?query=spring&limit=1",
            "items",
            vec![9, 8, 7],
        ),
    ] {
        let mut all = Vec::new();
        let mut next = url.to_owned();
        for _ in 0..4 {
            let (status, _, page) = f.get(&next).await;
            assert_eq!(status, StatusCode::OK, "{page}");
            all.extend(media_ids(&page[field]));
            let Some(cursor) = page["next_cursor"].as_str() else {
                break;
            };
            next = format!("{url}&cursor={cursor}");
        }
        assert_eq!(all, expected);
    }
    for category in ["combined", "scenes", "person", "tags"] {
        for limit in [-1, 0, 201] {
            assert_eq!(
                f.get(&format!("/api/search/{category}?query=trip&limit={limit}"))
                    .await
                    .0,
                StatusCode::UNPROCESSABLE_ENTITY
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn combined_without_vectors() {
    let f = fixture().await;
    let (status, _, r) = f.get("/api/search/combined").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(r, json!({"persons": [], "media": [], "next_cursor": null}));

    let (status, _, r) = f.get("/api/search/combined?query=x&order_by=size").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(r["detail"], "order_by must be 'relevance' or 'date'");
    // parameter validation comes first
    let (status, _, r) = f
        .get("/api/search/combined?query=x&order_by=size&limit=x")
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(r["detail"][0]["loc"], json!(["query", "limit"]));

    // exact filename (case-insensitive) or the name without its extension
    let (_, _, r) = f.get("/api/search/combined?query=%202.JPG%20").await;
    assert_eq!(media_ids(&r["media"]), [2]);
    assert_eq!(r["persons"], json!([]));
    let (_, _, r) = f.get("/api/search/combined?query=3").await;
    assert_eq!(media_ids(&r["media"]), [3]);
    assert!(
        r["media"][0]["inserted_at"]
            .as_str()
            .unwrap()
            .ends_with('Z')
    );

    // a person's name alone: their media, newest import first, no vectors
    let (status, _, r) = f.get("/api/search/combined?query=ann").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(r["persons"][0]["id"], 5);
    assert_eq!(r["persons"][0]["profile_face"]["id"], 11);
    assert_eq!(media_ids(&r["media"]), [2]);
    assert_eq!(r["next_cursor"], Value::Null);
    // persons only on the first page (an empty cursor counts as a page)
    let (_, _, r) = f.get("/api/search/combined?query=Ann&cursor=").await;
    assert_eq!(r["persons"], json!([]));
    assert_eq!(media_ids(&r["media"]), [2]);
}

#[tokio::test(flavor = "multi_thread")]
async fn person_names_are_cached_until_invalidated() {
    let f = fixture().await;
    let (_, _, r) = f.get("/api/search/combined?query=Ann").await;
    assert_eq!(r["persons"][0]["id"], 5);
    f.exec("UPDATE person SET name = 'Bea' WHERE id = 5").await;
    // Python's cache keeps the old names for up to a minute
    let (_, _, r) = f.get("/api/search/scenes?query=Ann").await;
    assert_eq!(r, json!({"items": [], "next_cursor": null}));
    f.state.person_names.invalidate();
    let (_, _, r) = f.get("/api/search/combined?query=Bea").await;
    assert_eq!(r["persons"][0]["name"], "Bea");
}

#[tokio::test(flavor = "multi_thread")]
async fn scenes_without_vectors() {
    let f = fixture().await;
    let (_, _, r) = f.get("/api/search/scenes").await;
    assert_eq!(r, json!({"items": [], "next_cursor": null}));
    // only a person's name: no text to search
    let (_, _, r) = f.get("/api/search/scenes?query=Ann").await;
    assert_eq!(r, json!({"items": [], "next_cursor": null}));
    // the cursor is read before the text is encoded
    let (status, _, r) = f.get("/api/search/scenes?query=dog&cursor=abc").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(r["detail"], "Invalid cursor format");
}

#[tokio::test(flavor = "multi_thread")]
async fn people_by_name() {
    let f = fixture().await;
    f.exec("INSERT INTO person (id, name, views, is_favorite, appearance_count) VALUES (6, 'Joanna Lee', 0, 1, 0)")
        .await;
    let (_, _, r) = f.get("/api/search/person?query=AN").await;
    let ids: Vec<i64> = r["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_i64().unwrap())
        .collect();
    assert_eq!(ids, [5, 6]); // most appearances first, then id
    assert_eq!(r["items"][1]["is_favorite"], true);
    assert_eq!(r["items"][1]["profile_face"], Value::Null);
    // every term somewhere in the name; `_` and `%` are literal
    let (_, _, r) = f.get("/api/search/person?query=lee%20jo").await;
    assert_eq!(r["items"][0]["id"], 6);
    let (_, _, r) = f.get("/api/search/person?query=a_").await;
    assert_eq!(r["items"], json!([]));
    let (_, _, r) = f.get("/api/search/person?query=%20%20").await;
    assert_eq!(r, json!({"items": [], "next_cursor": null}));
    // a full page carries a cursor, even when nothing follows
    let (_, _, r) = f.get("/api/search/person?query=a&limit=1").await;
    let cursor = r["next_cursor"].as_str().unwrap().to_string();
    let (_, _, r) = f
        .get(&format!(
            "/api/search/person?query=a&limit=1&cursor={cursor}"
        ))
        .await;
    assert_eq!(r["items"][0]["id"], 6);
}

#[tokio::test(flavor = "multi_thread")]
async fn tags_with_media_and_persons() {
    let f = fixture().await;
    f.exec("INSERT INTO persontaglink (person_id, tag_id) VALUES (5, 7)")
        .await;
    f.exec("UPDATE media SET missing_since = '2026-03-01 08:00:00.000000', xmp_state = '{\"rating\": 3}' WHERE id = 2")
        .await;
    let (status, _, r) = f.get("/api/search/tags?query=PRI").await;
    assert_eq!(status, StatusCode::OK);
    let tag = &r["items"][0];
    assert_eq!(tag["name"], "spring");
    assert_eq!(media_ids(&tag["media"]), [2]);
    let m = &tag["media"][0];
    assert_eq!(m["missing_since"], "2026-03-01T08:00:00Z");
    assert_eq!(m["inserted_at"], "2026-02-02T00:00:00.500000Z");
    assert_eq!(m["created_at"], "2026-01-03T10:00:00");
    assert_eq!(m["xmp_state"], json!({"rating": 3}));
    assert_eq!(m["faces_extracted"], true);
    assert_eq!(
        tag["persons"],
        json!([{"id": 5, "name": "Ann", "profile_face": {
            "id": 11, "media_id": 2, "thumbnail_path": "faces/11.jpg",
            "similarity": null, "timestamp": null}}])
    );
    // `ilike` without escaping: `%` matches every tag
    let (_, _, r) = f.get("/api/search/tags?query=%25").await;
    assert_eq!(r["items"][0]["id"], 7);
    let (_, _, r) = f.get("/api/search/tags").await;
    assert_eq!(r, json!({"items": [], "next_cursor": null}));
}

#[tokio::test(flavor = "multi_thread")]
async fn by_image_validation_and_uploads() {
    let f = fixture().await;
    let (status, _, r) = upload(&f, "/api/search/by-image?limit=x", "text/plain", Vec::new()).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        r["detail"],
        json!([
            {"type": "int_parsing", "loc": ["query", "limit"],
             "msg": "Input should be a valid integer, unable to parse string as an integer",
             "input": "x"},
            {"type": "missing", "loc": ["body", "file"], "msg": "Field required", "input": null}
        ])
    );
    // a form parse error comes before parameter validation
    let (status, _, r) = upload(&f, "/api/search/by-image?limit=x", MP, b"garbage".to_vec()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(r["detail"], "Invalid multipart data.");
    let (status, _, r) = upload(
        &f,
        "/api/search/by-image",
        "multipart/form-data",
        Vec::new(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(r["detail"], "Missing boundary in multipart.");
    // a text field is not a file
    let (status, _, r) = upload(
        &f,
        "/api/search/by-image",
        MP,
        file_part("name=\"file\"", b"abc"),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(r["detail"][0]["type"], "value_error");
    assert_eq!(r["detail"][0]["input"], "abc");
    assert_eq!(r["detail"][0]["ctx"], json!({"error": {}}));

    // read-only in presentation mode; bodies above axum's 2 MB default
    // still arrive (Starlette has no limit)
    let mut s = (*f.state.settings()).clone();
    s.general.presentation_mode = true;
    f.state.set_settings(s);
    let big = vec![b'x'; 3 * 1024 * 1024];
    let (status, _, r) = upload(
        &f,
        "/api/search/by-image",
        MP,
        file_part("name=\"file\"; filename=\"a.jpg\"", &big),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(r["detail"], "Invalid or corrupt image file.");

    let oversized = vec![b'x'; 64 * 1024 * 1024 + 1];
    let (status, _, r) = upload(
        &f,
        "/api/search/by-image",
        MP,
        file_part("name=\"file\"; filename=\"big.jpg\"", &oversized),
    )
    .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(r["detail"], "Choose an image of 64 MiB or smaller.");
    // Enforce the transport limit before parsing multipart or reading the image.
    let (status, _, r) = upload(&f, "/api/search/by-image", MP, vec![0; 65 * 1024 * 1024]).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(r["detail"], "Choose an image of 64 MiB or smaller.");
}

#[tokio::test(flavor = "multi_thread")]
async fn combined_filters_camera_family_size_and_person_before_paging() {
    let f = fixture().await;
    f.exec("INSERT INTO personmedialink(person_id,media_id,created_at) VALUES(5,1,'2026-02-01'),(5,3,'2026-02-01'),(5,4,'2026-02-01')").await;
    f.exec("UPDATE media SET size=125,width=2000,height=1500")
        .await;
    f.exec("INSERT INTO exifdata(media_id,make,model,extracted,location_set_manually) VALUES(2,'Apple','iPhone 13 Pro',1,0),(3,'Apple','iPhone 15',1,0)").await;
    let url = "/api/search/combined?query=Ann&media_type=image&camera_make=apple&camera_model=IPHONE&max_bytes=125&min_pixels=3000000&limit=1";
    let (_, _, first) = f.get(url).await;
    assert_eq!(media_ids(&first["media"]), [3]);
    let cursor = first["next_cursor"].as_str().unwrap();
    let (_, _, second) = f.get(&format!("{url}&cursor={cursor}")).await;
    assert_eq!(media_ids(&second["media"]), [2]);
    assert_eq!(second["persons"], json!([]));
    for extra in [
        "min_bytes=126&max_bytes=130",
        "camera_model=iphone%25",
        "media_type=video",
        "max_pixels=2999999&min_pixels=1",
    ] {
        assert_eq!(f.get(&format!("{url}&{extra}")).await.2["media"], json!([]));
    }
    assert_eq!(
        media_ids(
            &f.get("/api/search/combined?query=2.jpg&camera_model=iPhone")
                .await
                .2["media"]
        ),
        [2]
    );
    let (_, _, excluded) = f
        .get("/api/search/combined?query=2.jpg&camera_model=canon")
        .await;
    assert_eq!(excluded["media"], json!([]));
    let (_, _, subset) = f
        .get("/api/media/?media_ids=1&media_ids=2&camera_model=iphone&camera_match=contains")
        .await;
    assert_eq!(media_ids(&subset["items"]), [2]);
}

#[tokio::test(flavor = "multi_thread")]
async fn people_filters_require_all_and_exclude_any_across_faces_and_links() {
    let f = fixture().await;
    f.exec("INSERT INTO person(id,name,views,is_favorite,appearance_count) VALUES(6,'Beth',0,0,1),(7,'Chris',0,0,1)").await;
    f.exec("INSERT INTO personmedialink(person_id,media_id,created_at) VALUES (5,1,'2026-02-01'),(6,1,'2026-02-01'),(6,2,'2026-02-01'),(7,1,'2026-02-01')").await;
    let url = "/api/search/combined?query=Ann&include_person_ids=5&include_person_ids=6&exclude_person_ids=7&limit=1";
    let (_, _, hits) = f.get(url).await;
    assert_eq!(media_ids(&hits["media"]), [2]);
    assert!(hits["next_cursor"].is_null());
    let (_, _, hits) = f
        .get("/api/search/combined?query=2.jpg&exclude_person_ids=5")
        .await;
    assert_eq!(hits["media"], json!([]));
    let (_, _, subset) = f
        .get("/api/media/?media_ids=1&media_ids=2&include_person_ids=6&exclude_person_ids=7")
        .await;
    assert_eq!(media_ids(&subset["items"]), [2]);
    assert_eq!(
        f.get(&format!("{url}&exclude_person_ids=5")).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        f.get("/api/search/combined?query=Ann&include_person_ids=bad")
            .await
            .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
}
