//! P1-4 acceptance: sqlite-vec works on pooled connections, pragmas match
//! Python's engine, vec0 tables are created and searchable.

use omoide_db::{connect, ensure_vec_tables, vectors::vector_to_blob};
use sqlx::Row;

fn unit(v: &[f32]) -> Vec<f32> {
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    v.iter().map(|x| x / n).collect()
}

#[tokio::test]
async fn vec_version_pragmas_and_knn() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("database").join("omoide.db");
    let pool = connect(&path).await.unwrap();
    assert!(path.exists(), "database created");

    let version: String = sqlx::query_scalar("SELECT vec_version()")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(version, "v0.1.9", "same sqlite-vec as the Python pin");

    // Every pooled connection has the extension and the pragmas.
    let mut conns = Vec::new();
    for _ in 0..3 {
        let mut c = pool.acquire().await.unwrap();
        let journal: String = sqlx::query_scalar("PRAGMA journal_mode")
            .fetch_one(&mut *c)
            .await
            .unwrap();
        let sync: i64 = sqlx::query_scalar("PRAGMA synchronous")
            .fetch_one(&mut *c)
            .await
            .unwrap();
        let fk: i64 = sqlx::query_scalar("PRAGMA foreign_keys")
            .fetch_one(&mut *c)
            .await
            .unwrap();
        let timeout: i64 = sqlx::query_scalar("PRAGMA busy_timeout")
            .fetch_one(&mut *c)
            .await
            .unwrap();
        let _: String = sqlx::query_scalar("SELECT vec_version()")
            .fetch_one(&mut *c)
            .await
            .unwrap();
        assert_eq!(journal, "wal");
        assert_eq!(sync, 1, "NORMAL");
        assert_eq!(fk, 1);
        assert_eq!(timeout, 30_000);
        conns.push(c);
    }
    drop(conns);

    ensure_vec_tables(&pool, 512).await.unwrap();
    ensure_vec_tables(&pool, 512).await.unwrap(); // idempotent

    let names: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND sql LIKE '%USING vec0%' ORDER BY name",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        names,
        [
            "face_embeddings",
            "media_embeddings",
            "person_embeddings",
            "scene_embeddings"
        ]
    );

    // Same DDL text as Python's ensure_vec_tables leaves in sqlite_master
    // (SQLite drops IF NOT EXISTS and the trailing semicolon). Tables created
    // by Python's initial Alembic migration have different whitespace; schema
    // checks compare columns, never DDL text (PLAN.md §6.1).
    let ddl: String =
        sqlx::query_scalar("SELECT sql FROM sqlite_master WHERE name = 'person_embeddings'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(
        ddl.starts_with("CREATE VIRTUAL TABLE person_embeddings\n"),
        "{ddl:?}"
    );
    assert!(
        ddl.ends_with("embedding float[512]\n               )"),
        "{ddl:?}"
    );

    // KNN over little-endian f32 blobs, the query shape the Python code uses.
    let vectors = [
        (1i64, unit(&[1.0, 0.0, 0.0])),
        (2, unit(&[0.9, 0.1, 0.0])),
        (3, unit(&[0.0, 1.0, 0.0])),
    ];
    for (id, v) in &vectors {
        let mut padded = v.clone();
        padded.resize(512, 0.0);
        sqlx::query("INSERT INTO media_embeddings (media_id, embedding) VALUES (?, ?)")
            .bind(id)
            .bind(vector_to_blob(&padded))
            .execute(&pool)
            .await
            .unwrap();
    }
    let mut q = unit(&[1.0, 0.05, 0.0]);
    q.resize(512, 0.0);
    let rows = sqlx::query(
        "SELECT media_id, distance FROM media_embeddings WHERE embedding MATCH ? AND k = ? ORDER BY distance",
    )
    .bind(vector_to_blob(&q))
    .bind(2i64)
    .fetch_all(&pool)
    .await
    .unwrap();
    let ids: Vec<i64> = rows.iter().map(|r| r.get("media_id")).collect();
    assert_eq!(ids, [1, 2]);
    let d0: f64 = rows[0].get("distance");
    assert!(d0 > 0.0 && d0 < 0.1, "L2 distance {d0}");
}
