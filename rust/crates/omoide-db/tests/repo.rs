//! Repository behavior that the parity fixtures don't reach: the profile
//! face fallback (F105) and `delete_record`'s references.

use omoide_db::repo::{faces, media, persons};
use omoide_db::{connect, prepare_database};

async fn db() -> (tempfile::TempDir, omoide_db::SqlitePool) {
    let dir = tempfile::tempdir().unwrap();
    let pool = connect(&dir.path().join("omoide.db")).await.unwrap();
    prepare_database(&pool, 512).await.unwrap();
    sqlx::query(
        "INSERT INTO media (id, path, filename, size, views, inserted_at, created_at, faces_extracted, \
         embeddings_created, ran_auto_tagging, extracted_scenes, is_favorite, missing_confirmed) \
         VALUES (1, '/m/a.jpg', 'a.jpg', 1, 0, '2026-01-01 00:00:00.000000', '2026-01-01 00:00:00.000000', 0, 0, 0, 0, 0, 0)",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person (id, views, is_favorite, appearance_count) VALUES (7, 0, 0, 0)",
    )
    .execute(&pool)
    .await
    .unwrap();
    (dir, pool)
}

#[tokio::test]
async fn profile_fallback_uses_box_area() {
    let (_dir, pool) = db().await;
    let mut c = pool.acquire().await.unwrap();
    // [x, y, w, h]: the second face is the largest (100·100); Python's
    // xyxy reading would pick the first ((60−10)·(60−10) vs (100−300)·…).
    for (bbox, thumb) in [
        ([10, 10, 60, 60], "a.jpg"),
        ([300, 300, 100, 100], "b.jpg"),
        ([0, 0, 90, 90], ""),
    ] {
        let id = faces::insert(
            &mut c,
            1,
            &faces::NewFace {
                thumbnail_path: thumb.into(),
                bbox,
                timestamp: None,
                det_score: None,
                frontality: None,
            },
        )
        .await
        .unwrap();
        sqlx::query("UPDATE face SET person_id = 7 WHERE id = ?")
            .bind(id)
            .execute(&mut *c)
            .await
            .unwrap();
    }
    assert_eq!(
        persons::auto_select_profile_face(&mut c, 7).await.unwrap(),
        Some(2)
    );
    let profile: Option<i64> =
        sqlx::query_scalar("SELECT profile_face_id FROM person WHERE id = 7")
            .fetch_one(&mut *c)
            .await
            .unwrap();
    assert_eq!(profile, Some(2));
}

#[tokio::test]
async fn delete_record_clears_references() {
    let (dir, pool) = db().await;
    let mut c = pool.acquire().await.unwrap();
    let face = faces::insert(
        &mut c,
        1,
        &faces::NewFace {
            thumbnail_path: "faces/0/x.jpg".into(),
            bbox: [0, 0, 10, 10],
            timestamp: None,
            det_score: Some(0.9),
            frontality: None,
        },
    )
    .await
    .unwrap();
    omoide_db::repo::embeddings::put_face_embedding(&mut c, face, &[0.5; 512])
        .await
        .unwrap();
    sqlx::query("UPDATE face SET person_id = 7 WHERE id = ?")
        .bind(face)
        .execute(&mut *c)
        .await
        .unwrap();
    sqlx::query("UPDATE person SET profile_face_id = ? WHERE id = 7")
        .bind(face)
        .execute(&mut *c)
        .await
        .unwrap();
    std::fs::create_dir_all(dir.path().join("faces/0")).unwrap();
    std::fs::write(dir.path().join("faces/0/x.jpg"), b"x").unwrap();
    let files = media::delete_record(&mut c, 1, dir.path(), &dir.path().join("none.mp4"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(files.paths, vec![dir.path().join("faces/0/x.jpg")]);
    for table in ["media", "face", "face_embeddings"] {
        let n: i64 =
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
                .fetch_one(&mut *c)
                .await
                .unwrap();
        assert_eq!(n, 0, "{table}");
    }
    let profile: Option<i64> =
        sqlx::query_scalar("SELECT profile_face_id FROM person WHERE id = 7")
            .fetch_one(&mut *c)
            .await
            .unwrap();
    assert_eq!(profile, None);
    assert!(
        media::delete_record(&mut c, 1, dir.path(), dir.path())
            .await
            .unwrap()
            .is_none()
    );
}
