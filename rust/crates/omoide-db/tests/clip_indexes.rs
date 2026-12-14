use omoide_config::ClipModel;
use omoide_db::clip_index::{self, Index};
use omoide_db::repo::{embeddings, media, tasks};
use sqlx::{AssertSqlSafe, SqlitePool};

async fn profile() -> (tempfile::TempDir, SqlitePool) {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../out");
    std::fs::create_dir_all(&root).unwrap();
    let dir = tempfile::Builder::new()
        .prefix("clip-db-")
        .tempdir_in(root)
        .unwrap();
    let pool = omoide_db::connect(&dir.path().join("omoide.db"))
        .await
        .unwrap();
    omoide_db::prepare_database(&pool, 512).await.unwrap();
    sqlx::raw_sql(
        "INSERT INTO media(id,path,filename,duration,size,views,inserted_at,created_at,
         faces_extracted,embeddings_created,ran_auto_tagging,extracted_scenes,is_favorite)
         VALUES(1,'photo.jpg','photo.jpg',NULL,1,0,'2026-01-01','2026-01-01',1,1,1,1,1),
               (2,'video.mp4','video.mp4',3,1,0,'2026-01-01','2026-01-01',1,1,1,1,0);
         INSERT INTO scene(id,media_id,start_time,end_time) VALUES(7,2,0,3);",
    )
    .execute(&pool)
    .await
    .unwrap();
    (dir, pool)
}

#[tokio::test]
async fn legacy_requires_provenance_and_adoption_is_rollback_safe() {
    let (_dir, pool) = profile().await;
    let mut c = pool.acquire().await.unwrap();
    let model = ClipModel::RobertaBaseVitB32;
    let legacy = Index::legacy(model);
    embeddings::put_media_embedding(&mut c, legacy, 2, &[0.1; 512])
        .await
        .unwrap();
    embeddings::put_scene_embedding(&mut c, legacy, 7, 2, &[0.2; 512])
        .await
        .unwrap();
    // A user previously edited YAML to select a 768-dimensional encoder.
    clip_index::initialize(&pool, ClipModel::VitL14)
        .await
        .unwrap();
    assert_eq!(
        clip_index::active(&mut c, ClipModel::VitL14).await.unwrap(),
        None
    );
    let stored = clip_index::inventory(&mut c).await.unwrap();
    assert_eq!((stored.media_count, stored.scene_count), (1, 1));
    assert!(stored.matches(ClipModel::VitB32));
    assert!(stored.matches(model));
    assert!(!stored.matches(ClipModel::VitL14));
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await.unwrap();
    let adopted = clip_index::adopt(&mut tx, model).await.unwrap();
    assert!(clip_index::covered(&mut tx, adopted, 2).await.unwrap());
    assert_eq!(
        embeddings::scene_embedding(&mut tx, adopted, 7)
            .await
            .unwrap()
            .flatten()
            .unwrap(),
        vec![0.2; 512]
    );
    tx.rollback().await.unwrap();
    assert!(clip_index::registered(&mut c).await.unwrap().is_empty());
    assert_eq!(
        embeddings::media_embedding(&mut c, legacy, 2)
            .await
            .unwrap()
            .flatten()
            .unwrap(),
        vec![0.1; 512]
    );
    drop(c);
    pool.close().await;
}

#[tokio::test]
async fn isolates_models_checks_coverage_and_removes_inactive_storage() {
    let (_dir, pool) = profile().await;
    let default = ClipModel::RobertaBaseVitB32;
    clip_index::initialize(&pool, default).await.unwrap();
    clip_index::initialize(&pool, ClipModel::VitL14)
        .await
        .unwrap();
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await.unwrap();
    let (active, scope) = clip_index::active(&mut tx, ClipModel::VitL14)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(active.model, default);
    let second = clip_index::ensure(&mut tx, ClipModel::VitB32)
        .await
        .unwrap();
    let third = clip_index::ensure(&mut tx, ClipModel::VitL14)
        .await
        .unwrap();
    let indexes = [(active, 512), (second, 512), (third, 768)];
    for (index, dim) in indexes {
        let vector = vec![index.id() as f32; dim];
        embeddings::put_media_embedding(&mut tx, index, 1, &vector)
            .await
            .unwrap();
        embeddings::put_media_embedding(&mut tx, index, 2, &vector)
            .await
            .unwrap();
        embeddings::put_scene_embedding(&mut tx, index, 7, 2, &vector)
            .await
            .unwrap();
        clip_index::record_coverage(&mut tx, index, 1)
            .await
            .unwrap();
        clip_index::record_coverage(&mut tx, index, 2)
            .await
            .unwrap();
        assert_eq!(
            clip_index::build_counts(&mut tx, index).await.unwrap(),
            (2, 2)
        );
        assert_eq!(
            embeddings::media_embedding(&mut tx, index, 1)
                .await
                .unwrap()
                .flatten()
                .unwrap(),
            vector
        );
    }
    assert!(
        embeddings::put_scene_embedding(&mut tx, third, 8, 2, &[0.5; 512])
            .await
            .is_err()
    );
    assert!(clip_index::drop_index(&mut tx, active).await.is_err());
    tx.commit().await.unwrap();

    let mut reader = pool.begin().await.unwrap();
    assert_eq!(
        clip_index::active(&mut reader, default)
            .await
            .unwrap()
            .unwrap()
            .0,
        active
    );
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await.unwrap();
    sqlx::query("UPDATE clip_selection SET active_id=?,generation=generation+1")
        .bind(second.id())
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(clip_index::drop_index(&mut tx, active).await.unwrap() > 0);
    tx.commit().await.unwrap();
    // A search that had already selected the old index can finish against its snapshot.
    assert!(
        embeddings::media_embedding(&mut reader, active, 1)
            .await
            .unwrap()
            .is_some()
    );
    reader.rollback().await.unwrap();
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await.unwrap();
    let (selected, new_scope) = clip_index::active(&mut tx, default).await.unwrap().unwrap();
    assert_eq!(selected, second);
    assert_ne!(new_scope, scope);
    clip_index::invalidate(&mut tx, 2, Some(7)).await.unwrap();
    assert_eq!(
        clip_index::build_counts(&mut tx, third).await.unwrap(),
        (2, 1)
    );
    assert_eq!(
        clip_index::build_batch(&mut tx, third, 0).await.unwrap()[0].id,
        2
    );
    assert!(
        embeddings::scene_embedding(&mut tx, second, 7)
            .await
            .unwrap()
            .is_none()
    );
    media::delete_record(
        &mut tx,
        1,
        std::path::Path::new(""),
        std::path::Path::new(""),
    )
    .await
    .unwrap();
    assert!(
        embeddings::media_embedding(&mut tx, third, 1)
            .await
            .unwrap()
            .is_none()
    );
    tx.commit().await.unwrap();
    pool.close().await;
}

#[tokio::test]
async fn interruption_keeps_the_build_and_durable_errors() {
    let (_dir, pool) = profile().await;
    clip_index::initialize(&pool, ClipModel::default())
        .await
        .unwrap();
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await.unwrap();
    let target = clip_index::ensure(&mut tx, ClipModel::VitL14)
        .await
        .unwrap();
    let task = tasks::create(&mut tx, "rebuild_clip_index").await.unwrap();
    sqlx::query("UPDATE clip_selection SET pending_id=?,task_id=?,free_previous=1")
        .bind(target.id())
        .bind(&task)
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(tasks::start(&mut tx, &task, true).await.unwrap());
    clip_index::build_failure(&mut tx, &task, "video.mp4", "missing source")
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let mut c = pool.acquire().await.unwrap();
    tasks::cleanup_stale(&mut c).await.unwrap();
    assert_eq!(
        tasks::status(&mut c, &task).await.unwrap().as_deref(),
        Some("paused")
    );
    assert_eq!(
        clip_index::build_failures(&mut c, &task)
            .await
            .unwrap()
            .len(),
        1
    );
    let count: i64 = sqlx::query_scalar(AssertSqlSafe(format!(
        "SELECT count(*) FROM {}",
        target.media()
    )))
    .fetch_one(&mut *c)
    .await
    .unwrap();
    assert_eq!(count, 0);
    drop(c);
    pool.close().await;
}

#[test]
fn legacy_suggestion_prefers_configured_then_unique_then_default() {
    use clip_index::{LegacyInventory, Suggestion};
    let vectors = |dim: i64| LegacyInventory {
        media_count: 3,
        scene_count: 1,
        media_dimension: Some(dim),
        scene_dimension: Some(dim),
    };
    // The settings model wins when its dimension fits, even when shared.
    assert_eq!(
        vectors(512).suggest(ClipModel::VitB32),
        Some((ClipModel::VitB32, Suggestion::Configured))
    );
    // A shared dimension that the settings model does not have falls back
    // to the default model.
    assert_eq!(
        vectors(512).suggest(ClipModel::VitL14),
        Some((ClipModel::RobertaBaseVitB32, Suggestion::Default))
    );
    // A unique dimension identifies its model.
    assert_eq!(
        vectors(1024).suggest(ClipModel::default()),
        Some((ClipModel::RobertaLargeVitH14, Suggestion::OnlyDimension))
    );
    assert_eq!(vectors(384).suggest(ClipModel::default()), None);
    let mismatched = LegacyInventory {
        scene_dimension: Some(768),
        ..vectors(512)
    };
    assert_eq!(mismatched.suggest(ClipModel::default()), None);
    let empty = LegacyInventory {
        media_count: 0,
        scene_count: 0,
        ..vectors(512)
    };
    assert_eq!(empty.suggest(ClipModel::default()), None);
}

#[tokio::test]
async fn adopted_index_mirrors_to_legacy_tables_until_switched() {
    let (_dir, pool) = profile().await;
    let model = ClipModel::RobertaBaseVitB32;
    let mut c = pool.acquire().await.unwrap();
    embeddings::put_media_embedding(&mut c, Index::legacy(model), 2, &[0.1; 512])
        .await
        .unwrap();
    clip_index::initialize(&pool, model).await.unwrap();
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await.unwrap();
    let adopted = clip_index::adopt(&mut tx, model).await.unwrap();
    // Mirrors the selection update in `routes::clip::switch`.
    sqlx::query("UPDATE clip_selection SET active_id=?, legacy_resolved=1, legacy_owner=?")
        .bind(adopted.id())
        .bind(adopted.id())
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(clip_index::mirrors_legacy(&mut tx, adopted).await.unwrap());
    assert!(
        !clip_index::mirrors_legacy(&mut tx, Index::legacy(model))
            .await
            .unwrap()
    );
    let other = clip_index::ensure(&mut tx, ClipModel::VitB32)
        .await
        .unwrap();
    assert!(!clip_index::mirrors_legacy(&mut tx, other).await.unwrap());
    sqlx::query("UPDATE clip_selection SET active_id=?")
        .bind(other.id())
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(!clip_index::mirrors_legacy(&mut tx, adopted).await.unwrap());
    assert!(!clip_index::mirrors_legacy(&mut tx, other).await.unwrap());
    tx.rollback().await.unwrap();
    drop(c);
    pool.close().await;
}
