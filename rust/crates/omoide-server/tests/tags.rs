//! P4-6: the `/api/tags` routes on the test library. The contract tool
//! checks them against the Python recordings; these pin what the
//! recordings leave out (validation, 404s, feedback rows, auto links,
//! paging, the guard and the sidecar writes).
//!
//! `cargo test -p omoide-server --features load-dynamic`

mod common;

use axum::http::StatusCode;
use common::{Fixture, fixture, ids};
use serde_json::{Value, json};

async fn feedback(f: &Fixture, media_id: i64, tag_id: i64) -> Option<bool> {
    sqlx::query_scalar("SELECT accepted FROM mediatagfeedback WHERE media_id = ? AND tag_id = ?")
        .bind(media_id)
        .bind(tag_id)
        .fetch_optional(&f.state.pool())
        .await
        .unwrap()
}

async fn count(f: &Fixture, sql: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_string()))
        .fetch_one(&f.state.pool())
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn create_lowercases_and_reuses() {
    let f = fixture().await;
    let (status, _, r) = f
        .json("POST", "/api/tags/", json!({"name": "ΣΟΦΟΣ Beach"}))
        .await;
    assert_eq!(status, StatusCode::CREATED);
    // Python's `str.lower` (final sigma included)
    assert_eq!(r["name"], "σοφος beach");
    let id = r["id"].as_i64().unwrap();
    let (status, _, r) = f
        .json("POST", "/api/tags/", json!({"name": "σοφος BEACH"}))
        .await;
    assert_eq!((status, r["id"].as_i64()), (StatusCode::CREATED, Some(id)));
    let (_, _, r) = f
        .json("POST", "/api/tags/", json!({"name": "SPRING"}))
        .await;
    assert_eq!(r, json!({"name": "spring", "id": 7}));
    // validation of the embedded body
    let (status, _, r) = f.json("POST", "/api/tags/", json!({})).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(r["detail"][0]["loc"], json!(["body", "name"]));
    let (_, _, r) = f.json("POST", "/api/tags/", json!({"name": 3})).await;
    assert_eq!(r["detail"][0]["type"], "string_type");
}

#[tokio::test(flavor = "multi_thread")]
async fn get_and_list_with_cursor() {
    let f = fixture().await;
    f.exec("INSERT INTO tag (id, name) VALUES (8, 'beach'), (9, 'sea')")
        .await;
    f.exec("INSERT INTO persontaglink (person_id, tag_id) VALUES (5, 7)")
        .await;
    let (status, _, r) = f.get("/api/tags/7").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(r["name"], "spring");
    assert_eq!(r["media"][0]["id"], 2);
    assert_eq!(r["persons"][0]["name"], "Ann");
    assert_eq!(r["persons"][0]["profile_face"]["id"], 11);
    let (status, _, r) = f.get("/api/tags/99").await;
    assert_eq!(
        (status, r),
        (StatusCode::NOT_FOUND, json!({"detail": "Tag not found"}))
    );
    let (status, _, r) = f.get("/api/tags/x").await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(r["detail"][0]["loc"], json!(["path", "tag_id"]));

    let (_, _, page) = f.get("/api/tags/?limit=2").await;
    assert_eq!(ids(&page), [9, 8]);
    let cursor = page["next_cursor"].as_str().unwrap().to_string();
    let (_, _, page) = f.get(&format!("/api/tags/?limit=2&cursor={cursor}")).await;
    assert_eq!(ids(&page), [7]);
    assert_eq!(page["next_cursor"], Value::Null);
    let (_, _, page) = f.get("/api/tags/").await;
    assert_eq!(ids(&page), [9, 8, 7]);
    let (status, _, _) = f.get("/api/tags/?cursor=abc").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test(flavor = "multi_thread")]
async fn tag_sort_is_stable_across_pages_and_search() {
    let f = fixture().await;
    f.exec("INSERT INTO tag (id, name) VALUES (8, 'stone'), (9, 'Sand'), (10, 'sea')")
        .await;
    f.exec("INSERT INTO persontaglink (person_id, tag_id) VALUES (5, 7), (5, 8)")
        .await;
    f.exec("INSERT INTO mediataglink (media_id, tag_id) VALUES (1, 9)")
        .await;
    let (_, _, gallery) = f.get("/api/tags/?sort=usage_desc&previews=true").await;
    assert_eq!(gallery["items"][0]["media_count"], 1);
    assert_eq!(gallery["items"][0]["person_count"], 1);
    assert_eq!(gallery["items"][3]["media_count"], 0);
    for (sort, expected) in [
        ("newest", [10, 9, 8, 7]),
        ("oldest", [7, 8, 9, 10]),
        ("name_asc", [9, 10, 7, 8]),
        ("name_desc", [8, 7, 10, 9]),
        ("usage_desc", [7, 9, 8, 10]),
        ("usage_asc", [10, 9, 8, 7]),
    ] {
        for path in ["/api/tags/?", "/api/search/tags?query=s&"] {
            let url = format!("{path}sort={sort}&limit=2");
            let (status, _, first) = f.get(&url).await;
            assert_eq!(status, StatusCode::OK, "{url}: {first}");
            assert_eq!(ids(&first), expected[..2], "{url}");
            let cursor = first["next_cursor"].as_str().unwrap();
            let (_, _, second) = f.get(&format!("{url}&cursor={cursor}")).await;
            assert_eq!(ids(&second), expected[2..], "{url}");
            if sort == "usage_desc" {
                let uri = format!("{path}sort=usage_asc&cursor={cursor}");
                assert_eq!(f.get(&uri).await.0, StatusCode::BAD_REQUEST);
            }
        }
    }
    assert_eq!(
        f.get("/api/tags/?sort=invalid").await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn media_tags_record_feedback() {
    let f = fixture().await;
    // a new manual link: accepted feedback, no auto score
    let (status, _, _) = f.json("POST", "/api/tags/media/1/7", Value::Null).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(feedback(&f, 1, 7).await, Some(true));
    // accepting an auto link clears its score and source
    f.exec("INSERT INTO tag (id, name) VALUES (8, 'beach')")
        .await;
    f.exec("INSERT INTO mediataglink (media_id, tag_id, auto_score, auto_source) VALUES (3, 8, 0.4, 'clip')")
        .await;
    f.json("POST", "/api/tags/media/3/8", Value::Null).await;
    assert_eq!(
        count(&f, "SELECT count(*) FROM mediataglink WHERE media_id = 3 AND tag_id = 8 AND auto_score IS NULL AND auto_source IS NULL").await,
        1
    );
    // Removing the last link deletes the tag but keeps its rejection by name.
    let (status, _, _) = f.delete("/api/tags/media/3/8").await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(f.get("/api/tags/8").await.0, StatusCode::NOT_FOUND);
    assert_eq!(feedback(&f, 3, 8).await, None);
    let rejected = omoide_db::repo::tagging::rejected_tag_names(
        &mut f.state.pool().acquire().await.unwrap(),
        3,
    )
    .await
    .unwrap();
    assert!(rejected.contains("beach"));
    // SQLite can reuse the deleted id. The rejection must follow the name.
    f.exec("INSERT INTO tag (id, name) VALUES (8, 'another')")
        .await;
    assert_eq!(feedback(&f, 3, 8).await, None);
    let (_, _, beach) = f.json("POST", "/api/tags/", json!({"name":"Beach"})).await;
    let beach = beach["id"].as_i64().unwrap();
    assert_eq!(feedback(&f, 3, beach).await, Some(false));
    assert_eq!(
        count(&f, "SELECT count(*) FROM mediataglink WHERE media_id = 3").await,
        0
    );
    f.json("POST", &format!("/api/tags/media/3/{beach}"), Value::Null)
        .await;
    assert_eq!(feedback(&f, 3, beach).await, Some(true));
    assert_eq!(
        count(&f, "SELECT count(*) FROM detached_tag_rejection").await,
        0
    );
    // 404s and validation in declaration order
    let (status, _, r) = f.json("POST", "/api/tags/media/99/7", Value::Null).await;
    assert_eq!(
        (status, r),
        (StatusCode::NOT_FOUND, json!({"detail": "Media not found"}))
    );
    let (_, _, r) = f.json("POST", "/api/tags/media/1/99", Value::Null).await;
    assert_eq!(r, json!({"detail": "Tag not found"}));
    let (_, _, r) = f.delete("/api/tags/media/1/99").await;
    assert_eq!(r, json!({"detail": "Media or tag not found"}));
    let (_, _, r) = f.delete("/api/tags/media/x/y").await;
    let locs: Vec<Value> = r["detail"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["loc"].clone())
        .collect();
    assert_eq!(
        locs,
        [json!(["path", "media_id"]), json!(["path", "tag_id"])]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn last_link_across_media_and_people_removes_only_that_tag() {
    let f = fixture().await;
    f.exec("INSERT INTO tag (id, name) VALUES (8, 'pending'), (9, 'portrait')")
        .await;
    f.exec("INSERT INTO persontaglink (person_id, tag_id) VALUES (5, 7), (5, 9)")
        .await;
    f.exec("INSERT INTO mediataglink (media_id, tag_id) VALUES (3, 7)")
        .await;
    for media in [2, 3] {
        assert_eq!(
            f.delete(&format!("/api/tags/media/{media}/7")).await.0,
            StatusCode::NO_CONTENT
        );
        assert_eq!(f.get("/api/tags/7").await.0, StatusCode::OK);
        assert_eq!(feedback(&f, media, 7).await, Some(false));
    }
    for id in [7, 9] {
        assert_eq!(
            f.delete(&format!("/api/tags/person/5/{id}")).await.0,
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            f.get(&format!("/api/tags/{id}")).await.0,
            StatusCode::NOT_FOUND
        );
    }
    assert!(ids(&f.get("/api/search/tags?query=spring").await.2).is_empty());
    // No-op unlink must not remove an unrelated tag between create and attach.
    assert_eq!(
        f.delete("/api/tags/person/5/8").await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(ids(&f.get("/api/tags/").await.2), [8]);
    assert_eq!(
        count(&f, "SELECT count(*) FROM detached_tag_rejection").await,
        2
    );
    assert_eq!(count(&f, "SELECT count(*) FROM mediatagfeedback").await, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn person_tags_and_tag_delete() {
    let f = fixture().await;
    let (status, _, _) = f.json("POST", "/api/tags/person/5/7", Value::Null).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    // a second link violates the primary key, like Python's IntegrityError
    let (status, _, _) = f.json("POST", "/api/tags/person/5/7", Value::Null).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, _, r) = f.json("POST", "/api/tags/person/99/7", Value::Null).await;
    assert_eq!(r, json!({"detail": "Person not found"}));
    let (_, _, r) = f.json("POST", "/api/tags/person/5/99", Value::Null).await;
    assert_eq!(r, json!({"detail": "Tag not found"}));
    let (status, _, _) = f.delete("/api/tags/person/5/7").await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _, _) = f.delete("/api/tags/person/5/7").await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // deleting a tag takes its links and feedback along; unknown ids are 204
    f.json("POST", "/api/tags/person/5/7", Value::Null).await;
    f.json("POST", "/api/tags/media/1/7", Value::Null).await;
    let (status, _, _) = f.delete("/api/tags/7").await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    for table in ["tag", "mediataglink", "mediatagfeedback", "persontaglink"] {
        assert_eq!(
            count(&f, &format!("SELECT count(*) FROM {table}")).await,
            0,
            "{table}"
        );
    }
    let (status, _, _) = f.delete("/api/tags/7").await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[tokio::test(flavor = "multi_thread")]
async fn guarded_in_presentation_mode() {
    let f = fixture().await;
    let mut s = (*f.state.settings()).clone();
    s.general.presentation_mode = true;
    f.state.set_settings(s);
    for (method, uri) in [
        ("POST", "/api/tags/"),
        ("DELETE", "/api/tags/7"),
        ("POST", "/api/tags/media/1/7"),
        ("DELETE", "/api/tags/person/5/7"),
    ] {
        let (status, _, _) = f.json(method, uri, json!({"name": "x"})).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {uri}");
    }
    let (status, _, _) = f.get("/api/tags/7").await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test(flavor = "multi_thread")]
async fn sidecars_follow_tag_changes() {
    let f = fixture().await;
    let mut s = (*f.state.settings()).clone();
    let dir = s.general.data_dir.parent().unwrap().join("rw");
    std::fs::create_dir_all(&dir).unwrap();
    let photo = dir.join("2.jpg");
    std::fs::write(&photo, b"not decoded").unwrap();
    s.general.write_xmp_sidecars = true;
    s.general.media_dirs.push(omoide_config::MediaDirectory {
        path: dir.clone(),
        read_only: false,
    });
    f.state.set_settings(s);
    f.exec(&format!(
        "UPDATE media SET path = '{}' WHERE id = 2",
        photo.display()
    ))
    .await;
    let sidecar = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|e| e == "xmp"));
    assert!(sidecar.is_none());

    f.exec("INSERT INTO tag (id, name) VALUES (8, 'beach')")
        .await;
    f.json("POST", "/api/tags/media/2/8", Value::Null).await;
    let sidecar = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|e| e == "xmp"))
        .expect("sidecar written");
    let text = std::fs::read_to_string(&sidecar).unwrap();
    assert!(text.contains("beach") && text.contains("spring"), "{text}");
    // deleting the tag rewrites the sidecars of its media
    f.delete("/api/tags/8").await;
    let text = std::fs::read_to_string(&sidecar).unwrap();
    assert!(!text.contains("beach") && text.contains("spring"), "{text}");
    // media 1 is outside every writable dir: the change still goes through
    let (status, _, _) = f.json("POST", "/api/tags/media/1/7", Value::Null).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(feedback(&f, 1, 7).await, Some(true));
}
