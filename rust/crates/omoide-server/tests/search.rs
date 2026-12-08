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
}
