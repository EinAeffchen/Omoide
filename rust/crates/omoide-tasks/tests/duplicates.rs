//! `run_duplicate_detection` on rows that already carry a hash (no files, no
//! ffmpeg): only videos of the same length are grouped.
//!
//! Needs onnxruntime only to link: `cargo test -p omoide-tasks --features load-dynamic`.

use std::sync::Arc;

use omoide_config::AppSettings;
use omoide_db::repo::scan::{NewMedia, insert_media};
use omoide_db::repo::tasks;
use omoide_tasks::duplicates::run_duplicate_detection;
use omoide_tasks::processor::Context;
use omoide_tasks::session::Session;

/// Runs the task on media 1, 2, ... with these lengths (`None`: an image) and
/// hashes, after `sql`. Returns each group's id and members.
fn find_groups(media: &[(Option<f64>, &str)], sql: &'static str) -> Vec<(i64, String)> {
    let dir = tempfile::tempdir().unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _runtime = rt.enter(); // pooled connections are dropped outside `block_on`
    let pool = rt
        .block_on(omoide_db::connect(&dir.path().join("omoide.db")))
        .unwrap();
    rt.block_on(omoide_db::prepare_database(&pool, 512))
        .unwrap();
    let mut c = rt.block_on(pool.acquire()).unwrap();
    for (i, &(duration, phash)) in media.iter().enumerate() {
        let media = NewMedia {
            path: format!("/m/{i}"),
            filename: i.to_string(),
            size: 1,
            duration,
            width: None,
            height: None,
            created_at: Default::default(),
            phash: Some(phash.into()),
        };
        rt.block_on(insert_media(&mut c, &media)).unwrap();
    }
    rt.block_on(sqlx::raw_sql(sql).execute(&mut *c)).unwrap();
    let task = rt
        .block_on(tasks::create(&mut c, "find_duplicates"))
        .unwrap();
    let mut session = Session::open(rt.handle().clone(), pool.clone()).unwrap();
    let ctx = Context {
        settings: Arc::new(AppSettings::default()),
        ffmpeg: None,
    };
    run_duplicate_detection(&mut session, &ctx, &task, 2).unwrap();
    rt.block_on(
        sqlx::query_as(
            "SELECT group_id, group_concat(media_id ORDER BY media_id) FROM duplicatemedia \
             GROUP BY group_id ORDER BY group_id",
        )
        .fetch_all(&pool),
    )
    .unwrap()
}

#[test]
fn only_videos_of_the_same_length_are_grouped() {
    let groups = find_groups(
        &[
            // The same hash: 0.4 s apart is a copy, twice as long is not.
            (Some(10.0), "ff00000000000000"),
            (Some(10.4), "ff00000000000000"),
            (Some(20.0), "ff00000000000000"),
            // One bit apart: only with the same length.
            (Some(10.0), "00ffff0000000000"),
            (Some(20.0), "00ffff0000000001"),
            (Some(30.0), "0000ffffff000000"),
            (Some(30.0), "0000ffffff000001"),
            // Images have no length.
            (None, "000000ffffffff00"),
            (None, "000000ffffffff00"),
        ],
        "",
    );
    // The groups come in the order of their hashes, near ones last.
    let members: Vec<&str> = groups.iter().map(|(_, m)| m.as_str()).collect();
    assert_eq!(members, ["8,9", "1,2", "6,7"]);
}

#[test]
fn stored_groups_of_different_lengths_are_regrouped() {
    let groups = find_groups(
        &[
            (Some(10.0), "ff00000000000000"),
            (Some(10.0), "ff00000000000000"),
            (Some(20.0), "ff00000000000000"),
            (Some(30.0), "00ffff0000000000"),
            (Some(30.0), "00ffff0000000000"),
            // Correct groups that no pass would find again; the second is a chain.
            (Some(40.0), "0000ffffff000000"),
            (Some(40.0), "000000ffffffff00"),
            (Some(50.0), "f0f0f0f000000000"),
            (Some(50.4), "0f0f0f0f00000000"),
            (Some(50.8), "00000000f0f0f0f0"),
        ],
        "INSERT INTO duplicategroup (id, created_at) VALUES (1, '2026-01-01'), (2, '2026-01-01'), \
           (3, '2026-01-01'); \
         INSERT INTO duplicatemedia (group_id, media_id) VALUES \
           (1, 6), (1, 7), (2, 8), (2, 9), (2, 10), (3, 1), (3, 2), (3, 3), (3, 4), (3, 5); \
         INSERT INTO duplicateignore (media_id_a, media_id_b, created_at) \
           VALUES (4, 5, '2026-01-01')",
    );
    // Group 3 comes back under a new id: an open page could still act on 3.
    let want = [(1, "6,7"), (2, "8,9,10"), (4, "1,2")];
    assert_eq!(groups, want.map(|(id, m)| (id, m.to_owned())));
}
