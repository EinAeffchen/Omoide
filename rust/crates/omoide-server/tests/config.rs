//! P4-10: the `/api/config` routes on the test library. The contract tool
//! checks them against the Python recordings; these pin the save
//! validation (F166), the media-dir removal acknowledgement, the
//! presentation lock, reload and the profile list.
//!
//! `cargo test -p omoide-server --features load-dynamic`

mod common;

#[tokio::test(flavor = "multi_thread")]
async fn directory_picker_contract_and_guards() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let f = fixture().await;
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    assert!(
        f.state
            .directory_picker
            .set(Arc::new(move || {
                let (send, recv) = tokio::sync::oneshot::channel();
                let n = count.fetch_add(1, Ordering::SeqCst);
                let _ = send.send(match n {
                    0 => Ok("C:/Photos/旅行".into()),
                    1 => Ok(String::new()),
                    _ => Err("native failure".into()),
                });
                recv
            }))
            .is_ok()
    );
    let (status, _, body) = f.get("/api/config/pick-directory").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"path":"C:/Photos/旅行"}));
    let (status, _, body) = f.get("/api/config/pick-directory").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"path":""}));
    assert_eq!(
        f.get("/api/config/pick-directory").await.0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    let permit = f.state.directory_picker_gate.acquire().await.unwrap();
    assert_eq!(
        f.get("/api/config/pick-directory").await.0,
        StatusCode::CONFLICT
    );
    drop(permit);
    let mut settings = (*f.state.settings()).clone();
    settings.general.is_docker = true;
    f.state.set_settings(settings.clone());
    let (status, _, body) = f.get("/api/config/pick-directory").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["detail"], "Folder picker not available in Docker.");
    settings.general.presentation_mode = true;
    f.state.set_settings(settings);
    assert_eq!(
        f.get("/api/config/pick-directory").await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}

use std::path::PathBuf;

use axum::http::StatusCode;
use common::{Fixture, fixture};
use serde_json::{Value, json};

fn root(f: &Fixture) -> PathBuf {
    f.state
        .settings()
        .general
        .data_dir
        .parent()
        .unwrap()
        .to_path_buf()
}

async fn count(f: &Fixture, sql: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_string()))
        .fetch_one(&f.state.pool())
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn save_echoes_and_rejects_invalid_settings() {
    let f = fixture().await;
    let (status, _, current) = f.get("/api/config/").await;
    assert_eq!(status, StatusCode::OK);
    assert!(current["general"]["database_url"].as_str().is_some());

    let mut changed = current.clone();
    changed["general"]["port"] = json!(9000);
    changed["tagging"]["custom_tags"] = json!([" Sunset ", "sunset", "Boat"]);
    changed["tagging"]["auto_tagging"] = json!(false);
    let (status, _, saved) = f
        .json("POST", "/api/config/", json!({"settings": changed}))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(saved["general"]["port"], 9000);
    assert_eq!(saved["tagging"]["custom_tags"], json!(["Sunset", "Boat"]));
    // runtime values win over the payload's (F19)
    assert_eq!(saved["general"]["data_dir"], current["general"]["data_dir"]);
    let yaml =
        std::fs::read_to_string(f.state.settings().general.data_dir.join("config.yaml")).unwrap();
    assert!(yaml.contains("port: 9000"));
    assert!(!yaml.contains("data_dir"));
    // the running settings change with the next reload only
    assert_ne!(f.state.settings().general.port, 9000);
    // auto tagging is off: no custom tagging task
    assert_eq!(count(&f, "SELECT COUNT(*) FROM processingtask").await, 0);

    // the bare AppSettings form of the union
    let (status, _, _) = f.json("POST", "/api/config/", current.clone()).await;
    assert_eq!(status, StatusCode::OK);
    // an invalid `settings` is refused (Python saved defaults instead: F166)
    let (status, _, r) = f
        .json(
            "POST",
            "/api/config/",
            json!({"settings": {"general": {"port": "x"}}}),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(r["detail"][0]["loc"], json!(["body", "settings"]));
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_a_media_dir_needs_the_acknowledgement() {
    let f = fixture().await;
    let lib = f.state.settings().general.media_dirs[0].path.clone();
    std::fs::create_dir_all(&lib).unwrap();
    f.exec(&format!(
        "INSERT INTO media (id, path, filename, size, inserted_at, created_at, views, is_favorite, \
         faces_extracted, embeddings_created, ran_auto_tagging, extracted_scenes, missing_confirmed) \
         VALUES (30, '{}', 'x.jpg', 1, '2026-02-05 00:00:00.000000', \
         '2026-01-01 10:00:00.000000', 0, 0, 1, 1, 1, 1, 0)",
        lib.join("x.jpg").display()
    ))
    .await;
    let (_, _, mut settings) = f.get("/api/config/").await;
    settings["general"]["media_dirs"] = json!([]);
    let (status, _, r) = f
        .json("POST", "/api/config/", json!({"settings": settings}))
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(r["detail"]["media_records_to_remove"], 1);
    assert_eq!(r["detail"]["requires_acknowledgement"], true);
    assert_eq!(
        count(&f, "SELECT COUNT(*) FROM media WHERE id = 30").await,
        1
    );

    let (status, _, _) = f
        .json(
            "POST",
            "/api/config/",
            json!({"settings": settings, "acknowledge_media_dir_removals": true}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        count(&f, "SELECT COUNT(*) FROM media WHERE id = 30").await,
        0
    );
    // media outside the removed dir stay
    assert_eq!(count(&f, "SELECT COUNT(*) FROM media").await, 4);
}

#[tokio::test(flavor = "multi_thread")]
async fn presentation_mode_closes_even_the_reads() {
    let f = fixture().await;
    let mut s = (*f.state.settings()).clone();
    s.general.presentation_mode = true;
    f.state.set_settings(s);
    for uri in [
        "/api/config/",
        "/api/config/profiles",
        "/api/config/ram-model",
    ] {
        let (status, _, r) = f.get(uri).await;
        assert_eq!(
            (status, r),
            (
                StatusCode::FORBIDDEN,
                json!({"detail": "Not allowed in presentation mode."})
            ),
            "{uri}"
        );
    }
    // other GET routes stay open
    let (status, _, _) = f.get("/api/untagged").await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test(flavor = "multi_thread")]
async fn reload_and_profiles() {
    let f = fixture().await;
    let root = root(&f);
    let (_, _, r) = f.get("/api/config/ram-model").await;
    assert_eq!(
        r,
        json!({"status": "disabled", "mode": "automatic", "error": null})
    );
    let (_, _, r) = f.get("/api/config/profiles").await;
    assert_eq!(r["profiles"], json!([]));

    // no bootstrap yet: the reload makes the config dir the default profile
    let (status, headers, _) = f.json("POST", "/api/config/reload", Value::Null).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(headers["content-type"], "application/json");
    let config_dir = root.join("config");
    assert_eq!(
        f.state.settings().general.data_dir.canonicalize().unwrap(),
        config_dir.canonicalize().unwrap()
    );

    let missing = root.join("nope");
    let (status, _, r) = f
        .json(
            "POST",
            "/api/config/profiles/add",
            json!({"path": missing.to_string_lossy()}),
        )
        .await;
    assert_eq!(
        (status, r),
        (
            StatusCode::BAD_REQUEST,
            json!({"detail": "Selected path does not exist or is not a directory."})
        )
    );
    let other = root.join("other");
    std::fs::create_dir_all(&other).unwrap();
    for _ in 0..2 {
        let (status, _, _) = f
            .json(
                "POST",
                "/api/config/profiles/add",
                json!({"path": other.to_string_lossy(), "name": "  "}),
            )
            .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    }
    let (_, _, r) = f.get("/api/config/profiles").await;
    let names: Vec<&str> = r["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    // the default profile; a blank name falls back to "Profile" (not the folder)
    assert_eq!(names, ["Default", "Profile"]);

    // a running task blocks profile changes
    f.exec("INSERT INTO processingtask (id, task_type, status, processed, total, created_at) VALUES ('t1', 'scan', 'running', 0, 0, '2026-01-01 00:00:00.000000')")
        .await;
    let (status, _, _) = f
        .json(
            "POST",
            "/api/config/profiles/remove",
            json!({"path": other.to_string_lossy()}),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    f.exec("DELETE FROM processingtask").await;

    let (status, _, r) = f
        .json(
            "POST",
            "/api/config/profiles/remove",
            json!({"path": config_dir.to_string_lossy()}),
        )
        .await;
    assert_eq!(
        (status, r["detail"].as_str()),
        (
            StatusCode::BAD_REQUEST,
            Some("Cannot remove the active profile. Switch to another profile first.")
        )
    );

    // a new profile below the given base, inside a stray `.omoide`
    let base = root.join("profiles").join(".omoide");
    let (status, _, _) = f
        .json(
            "POST",
            "/api/config/profiles/create",
            json!({"path": base.to_string_lossy(), "name": "Trip"}),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let created = root.join("profiles").join("Trip");
    // macOS resolves /var to /private/var when creating/switching profiles.
    // Compare the actual directories rather than their symlink spellings.
    assert_eq!(
        f.state.settings().general.data_dir.canonicalize().unwrap(),
        created.canonicalize().unwrap()
    );
    assert!(created.join("config.yaml").exists());
    // the new profile has its own (empty) database
    assert_eq!(count(&f, "SELECT COUNT(*) FROM media").await, 0);
    let (_, _, r) = f.get("/api/config/profile-health").await;
    assert_eq!(
        (r["active_exists"].as_bool(), r["has_db"].as_bool()),
        (Some(true), Some(true))
    );
    let (status, _, _) = f
        .json(
            "POST",
            "/api/config/profiles/create",
            json!({"path": created.to_string_lossy()}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // back to the first profile
    let (status, _, _) = f
        .json(
            "POST",
            "/api/config/profiles/switch",
            json!({"path": config_dir.to_string_lossy()}),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(
        f.state.settings().general.data_dir.canonicalize().unwrap(),
        config_dir.canonicalize().unwrap()
    );
    let (status, _, _) = f
        .json(
            "POST",
            "/api/config/profiles/remove",
            json!({"path": other.to_string_lossy()}),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, _, r) = f.get("/api/config/profiles").await;
    assert_eq!(r["profiles"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn temporary_profile_keeps_selection_and_refuses_scans() {
    use omoide_config::profiles::write_bootstrap;
    use omoide_config::{ConfigError, load_settings, yaml::Mapping};

    let f = fixture().await;
    let mut env = f.state.env.clone();
    let unavailable = root(&f).join("unavailable");
    let mut bootstrap = Mapping::new();
    bootstrap.insert(
        "active_profile".into(),
        unavailable.to_string_lossy().as_ref().into(),
    );
    write_bootstrap(&env, &bootstrap).unwrap();
    let saved_bootstrap = std::fs::read(env.bootstrap_file()).unwrap();
    env.overrides.extend([
        (
            "OMOIDE_GENERAL__MEDIA_DIRS".into(),
            unavailable.to_string_lossy().into_owned(),
        ),
        ("OMOIDE_SCAN__AUTO_SCAN".into(), "true".into()),
    ]);
    assert!(
        matches!(load_settings(&env), Err(ConfigError::ProfileUnavailable { path, .. }) if path == unavailable)
    );

    for (path, payload) in [
        ("/api/config/reload", Value::Null),
        ("/api/config/profiles/switch", json!({"path": unavailable})),
    ] {
        let (status, _, body) = f.json("POST", path, payload).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert!(
            body["detail"]
                .as_str()
                .unwrap()
                .contains(unavailable.to_str().unwrap())
        );
    }
    assert!(!unavailable.exists());

    let (temporary, temporary_env, settings) =
        omoide_server::startup::load_temporary_profile(&env).unwrap();
    assert_eq!(settings.general.data_dir, temporary.path());
    assert!(settings.general.media_dirs.is_empty());
    assert!(!settings.scan.auto_scan);
    assert!(settings.general.presentation_mode);
    let pool = omoide_db::connect(&settings.general.database_path())
        .await
        .unwrap();
    omoide_db::prepare_database(&pool, settings.ai.clip_model_embedding_size())
        .await
        .unwrap();
    let state = omoide_server::AppState::new(
        temporary_env,
        settings,
        pool,
        tokio::runtime::Handle::current(),
    );
    state.configure_auto_scan();
    assert!(state.scheduler().is_none());
    let app = omoide_server::router(state.clone());
    let response = tower::ServiceExt::oneshot(
        app,
        axum::http::Request::post("/api/tasks/scan")
            .body(axum::body::Body::empty())
            .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM processingtask")
            .fetch_one(&state.pool())
            .await
            .unwrap(),
        0
    );
    state.pool().close().await;
    drop(state);
    temporary.close().unwrap();
    assert_eq!(
        std::fs::read(env.bootstrap_file()).unwrap(),
        saved_bootstrap
    );
    assert!(!unavailable.exists());
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn profile_aliases_are_not_duplicated_and_can_be_removed() {
    use omoide_config::profiles::{read_bootstrap, write_bootstrap};

    let f = fixture().await;
    let (status, _, _) = f.json("POST", "/api/config/reload", Value::Null).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let config = f.state.settings().general.data_dir.clone();
    let alias = root(&f).join("profile-alias");
    std::os::unix::fs::symlink(&config, &alias).unwrap();
    // Existing bootstrap files may retain a symlink spelling (macOS /var,
    // for example) while profile routes resolve their request paths.
    let mut bootstrap = read_bootstrap(&f.state.env);
    bootstrap
        .get_mut("profiles")
        .unwrap()
        .as_sequence_mut()
        .unwrap()[0]
        .as_mapping_mut()
        .unwrap()
        .insert("path".into(), alias.to_string_lossy().into_owned().into());
    write_bootstrap(&f.state.env, &bootstrap).unwrap();
    for route in ["add", "switch"] {
        let (status, _, _) = f
            .json(
                "POST",
                &format!("/api/config/profiles/{route}"),
                json!({"path": config}),
            )
            .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (_, _, body) = f.get("/api/config/profiles").await;
        assert_eq!(body["profiles"].as_array().unwrap().len(), 1);
    }
    let (status, _, _) = f
        .json(
            "POST",
            "/api/config/profiles/remove",
            json!({"path": alias}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _, _) = f
        .json(
            "POST",
            "/api/config/profiles/create",
            json!({"path": root(&f).join("second")}),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _, _) = f
        .json(
            "POST",
            "/api/config/profiles/remove",
            json!({"path": config}),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, _, body) = f.get("/api/config/profiles").await;
    assert_eq!(body["profiles"].as_array().unwrap().len(), 1);
    assert!(config.join("config.yaml").is_file());
    assert!(alias.is_dir());
}

#[tokio::test(flavor = "multi_thread")]
async fn custom_tagging_without_tags_completes() {
    let f = fixture().await;
    f.exec("INSERT INTO processingtask (id, task_type, status, processed, total, created_at) VALUES ('t2', 'auto_tag_custom', 'pending', 0, 0, '2026-01-01 00:00:00.000000')")
        .await;
    let state = f.state.clone();
    tokio::task::spawn_blocking(move || {
        let mut s = state.session().unwrap();
        let ctx = state.context();
        omoide_tasks::custom_tagging::run_queued(&mut s, &ctx, "t2", &["  ".to_string()])
    })
    .await
    .unwrap()
    .unwrap();
    let row: (String, i64, i64, Option<String>) = sqlx::query_as(
        "SELECT status, total, processed, finished_at FROM processingtask WHERE id = 't2'",
    )
    .fetch_one(&f.state.pool())
    .await
    .unwrap();
    assert_eq!((row.0.as_str(), row.1, row.2), ("completed", 4, 0));
    assert!(row.3.is_some());
}
