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
    // The same effective settings are now live and stored.
    assert_eq!(f.state.settings().general.port, 9000);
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

    let mut blank_directory = current;
    blank_directory["general"]["media_dirs"] = json!([{"path": " ", "read_only": "false"}]);
    let (status, _, r) = f
        .json("POST", "/api/config/", json!({"settings": blank_directory}))
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        r["detail"][0]["msg"]
            .as_str()
            .unwrap()
            .contains("path must not be blank")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn save_keeps_deployment_settings_out_of_the_profile_file() {
    use omoide_config::{
        FaceClusteringPreset, RuntimeEnv, load_profile_settings, parse_config_yaml,
    };

    let mut f = fixture().await;
    let profile = f.state.settings().general.data_dir.clone();
    let path = profile.join("config.yaml");
    std::fs::write(
        &path,
        "general:\n  port: 8127\nscan:\n  VIDEO_SUFFIXES: [.mov]\n\
         face_recognition:\n  cw_threshold: 0.81\ntagging:\n  auto_tagging: false\n  tag_descriptions:\n    dog: [file description]\n",
    )
    .unwrap();
    let mut env = f.state.env.clone();
    env.overrides = vec![
        ("OMOIDE_GENERAL__PORT".into(), "9127".into()),
        ("OMOIDE_SCAN__VIDEO_SUFFIXES".into(), ".mkv".into()),
        ("OMOIDE_SCAN__IMAGE_SUFFIXES".into(), "".into()),
        ("OMOIDE_FACE_RECOGNITION__PRESET".into(), "strict".into()),
        (
            "OMOIDE_TAGGING__TAG_DESCRIPTIONS__DOG".into(),
            "managed description".into(),
        ),
    ];
    let effective = load_profile_settings(&env, &profile).unwrap();
    std::sync::Arc::get_mut(&mut f.state).unwrap().env = env.clone();
    f.state.set_settings(effective);

    let (status, _, mut draft) = f.get("/api/config/").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(draft["general"]["port"], 9127);
    assert_eq!(draft["scan"]["VIDEO_SUFFIXES"], json!([".mkv"]));
    assert_eq!(draft["face_recognition"]["cw_threshold"], 0.7);
    draft["general"]["port"] = json!(9999);
    draft["general"]["meme_mode"] = json!(true);
    draft["face_recognition"]["face_detection_max_video_frames"] = json!(20);
    draft["tagging"]["tag_descriptions"]["cat"] = json!(["a cat"]);
    let (status, _, saved) = f
        .json("POST", "/api/config/", json!({"settings": draft}))
        .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["general"]["port"], 9127);
    assert_eq!(saved["general"]["meme_mode"], true);
    assert_eq!(
        saved["tagging"]["tag_descriptions"]["dog"],
        json!(["managed description"])
    );
    assert_eq!(f.get("/api/config/").await.2, saved);

    let yaml = std::fs::read_to_string(&path).unwrap();
    let stored = parse_config_yaml(&yaml, &path).unwrap();
    assert!(
        !stored["scan"]
            .as_mapping()
            .unwrap()
            .contains_key("IMAGE_SUFFIXES")
    );
    assert!(
        !stored["face_recognition"]
            .as_mapping()
            .unwrap()
            .contains_key("preset")
    );
    let restarted = load_profile_settings(&env, &profile).unwrap();
    assert_eq!(restarted.to_api_json(), saved);

    let unmanaged = RuntimeEnv::isolated(&env.config_dir);
    let restored = load_profile_settings(&unmanaged, &profile).unwrap();
    assert_eq!(restored.general.port, 8127);
    assert!(restored.general.meme_mode);
    assert_eq!(restored.scan.video_suffixes, [".mov"]);
    assert!(restored.scan.image_suffixes.iter().any(|s| s == ".jpg"));
    assert_eq!(
        restored.face_recognition.preset,
        FaceClusteringPreset::Custom
    );
    assert_eq!(restored.face_recognition.cw_threshold, 0.81);
    assert_eq!(
        restored.face_recognition.face_detection_max_video_frames,
        20
    );
    assert_eq!(
        restored.tagging.tag_descriptions["dog"],
        ["file description"]
    );
    assert_eq!(restored.tagging.tag_descriptions["cat"], ["a cat"]);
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
    // A blank name uses the directory name.
    assert_eq!(names, ["Default", "other"]);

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
    assert_eq!(
        f.state.settings().face_recognition.preset,
        omoide_config::FaceClusteringPreset::Normal
    );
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

    // Switching resolves the path first, which on Windows also expands 8.3 short
    // names (the hosted runner's temp folder is under C:\Users\RUNNER~1).
    let resolved = omoide_config::pypath::resolve_path_safe(&unavailable);
    for (path, payload) in [
        ("/api/config/reload", Value::Null),
        ("/api/config/profiles/switch", json!({"path": unavailable})),
    ] {
        let (status, _, body) = f.json("POST", path, payload).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        let detail = body["detail"].as_str().unwrap();
        assert!(
            [&unavailable, &resolved]
                .iter()
                .any(|p| detail.contains(p.to_str().unwrap())),
            "{detail}"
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
    let mut bootstrap = read_bootstrap(&f.state.env).unwrap();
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

#[tokio::test]
async fn incompatible_destination_stops_startup_and_leaves_active_profile_open() {
    use omoide_config::profiles::write_bootstrap;
    use omoide_config::{load_profile_settings, yaml::Mapping};

    let f = fixture().await;
    let active = f.state.settings().general.data_dir.clone();
    let dest = root(&f).join("other-library");
    std::fs::create_dir(&dest).unwrap();
    std::fs::write(dest.join("config.yaml"), "{}\n").unwrap();
    let mut bootstrap = Mapping::new();
    bootstrap.insert(
        "active_profile".into(),
        active.to_string_lossy().as_ref().into(),
    );
    write_bootstrap(&f.state.env, &bootstrap).unwrap();
    let saved_bootstrap = std::fs::read(f.state.env.bootstrap_file()).unwrap();
    let settings = load_profile_settings(&f.state.env, &dest).unwrap();
    let other_pool = omoide_db::connect(&settings.general.database_path())
        .await
        .unwrap();
    omoide_db::run_migrations(&other_pool, 512).await.unwrap();
    sqlx::query("UPDATE alembic_version SET version_num = 'ffffffffffff'")
        .execute(&other_pool)
        .await
        .unwrap();

    for expected in ["ffffffffffff", "ix_mediatagfeedback_tag_id"] {
        let error = omoide_server::startup::startup(f.state.env.clone(), settings.clone())
            .await
            .err()
            .expect("startup must reject the incompatible database");
        assert!(
            error.contains(expected) && error.contains("other-library"),
            "{error}"
        );
        let (status, _, reply) = f
            .json("POST", "/api/config/profiles/switch", json!({"path": dest}))
            .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{reply}");
        let detail = reply["detail"].as_str().unwrap();
        assert!(
            detail.contains(expected) && detail.contains("other-library"),
            "{detail}"
        );
        assert_eq!(f.state.settings().general.data_dir, active);
        assert_eq!(count(&f, "SELECT COUNT(*) FROM media").await, 4);
        assert_eq!(
            std::fs::read(f.state.env.bootstrap_file()).unwrap(),
            saved_bootstrap
        );

        if expected == "ffffffffffff" {
            sqlx::raw_sql(
                "UPDATE alembic_version SET version_num = 'e8f9a0b1c2d3';
                DROP INDEX ix_mediatagfeedback_tag_id;
                CREATE INDEX ix_mediatagfeedback_tag_id ON mediatagfeedback (media_id)",
            )
            .execute(&other_pool)
            .await
            .unwrap();
        }
    }

    sqlx::query("DROP INDEX ix_mediatagfeedback_tag_id")
        .execute(&other_pool)
        .await
        .unwrap();
    let (status, _, reply) = f
        .json("POST", "/api/config/profiles/switch", json!({"path": dest}))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{reply}");
    assert_eq!(
        f.state.settings().general.data_dir.canonicalize().unwrap(),
        dest.canonicalize().unwrap()
    );
    assert_eq!(count(&f, "SELECT COUNT(*) FROM media").await, 0);
}

#[tokio::test]
async fn failed_reload_does_not_apply_the_new_settings() {
    let f = fixture().await;
    let initial = f.state.settings();
    let mut changed = (*initial).clone();
    changed.scan.auto_scan = true;
    omoide_config::save_settings(&changed, &initial.general.data_dir).unwrap();
    let mut bootstrap = omoide_config::yaml::Mapping::new();
    bootstrap.insert(
        "active_profile".into(),
        initial.general.data_dir.to_string_lossy().as_ref().into(),
    );
    omoide_config::profiles::write_bootstrap(&f.state.env, &bootstrap).unwrap();
    f.exec("UPDATE alembic_version SET version_num = 'ffffffffffff'")
        .await;

    let (status, _, reply) = f.json("POST", "/api/config/reload", Value::Null).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{reply}");
    assert!(reply["detail"].as_str().unwrap().contains("ffffffffffff"));
    assert_eq!(f.state.settings(), initial);
    assert!(f.state.scheduler().is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn paused_queue_stays_with_its_profile_and_active_work_blocks_updates() {
    use omoide_db::repo::{processor_runs, tasks};

    let f = fixture().await;
    let old_pool = f.state.pool();
    let old = f.state.settings();
    omoide_config::save_settings(&old, &old.general.data_dir).unwrap();
    let dest = root(&f).join("destination");
    std::fs::create_dir(&dest).unwrap();
    std::fs::write(dest.join("config.yaml"), "{}\n").unwrap();
    let mut tx = old_pool.begin().await.unwrap();
    processor_runs::ensure(&mut tx).await.unwrap();
    let id = tasks::create(&mut tx, "run_processor").await.unwrap();
    processor_runs::create(&mut tx, &id, "blur", true)
        .await
        .unwrap();
    processor_runs::initialize(&mut tx, &id, None)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    for status in ["pending", "running", "pausing"] {
        sqlx::query("UPDATE processingtask SET status = ? WHERE id = ?")
            .bind(status)
            .bind(&id)
            .execute(&old_pool)
            .await
            .unwrap();
        for (endpoint, payload) in [
            ("/api/config/profiles/switch", json!({"path": dest})),
            ("/api/config/reload", Value::Null),
            ("/api/config/", old.to_api_json()),
        ] {
            let (code, _, reply) = f.json("POST", endpoint, payload).await;
            assert_eq!(code, StatusCode::CONFLICT, "{status} {endpoint}: {reply}");
        }
    }
    sqlx::query("UPDATE processingtask SET status = 'paused' WHERE id = ?")
        .bind(&id)
        .execute(&old_pool)
        .await
        .unwrap();
    let queued = || {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM processor_run_item WHERE task_id = ?")
            .bind(&id)
            .fetch_one(&old_pool)
    };
    let remaining = queued().await.unwrap();
    assert!(remaining > 0);
    let (code, _, reply) = f
        .json("POST", "/api/config/profiles/switch", json!({"path": dest}))
        .await;
    assert_eq!(code, StatusCode::NO_CONTENT, "{reply}");
    assert_eq!(count(&f, "SELECT count(*) FROM processingtask").await, 0);
    assert_eq!(
        f.json("POST", &format!("/api/tasks/{id}/resume"), Value::Null)
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(queued().await.unwrap(), remaining);

    let (code, _, reply) = f
        .json(
            "POST",
            "/api/config/profiles/switch",
            json!({"path": old.general.data_dir}),
        )
        .await;
    assert_eq!(code, StatusCode::NO_CONTENT, "{reply}");
    let (code, _, reply) = f
        .json("POST", &format!("/api/tasks/{id}/resume"), Value::Null)
        .await;
    assert_eq!(
        (code, reply),
        (StatusCode::OK, json!({"status": "pending"}))
    );
    assert_eq!(queued().await.unwrap(), remaining);
}

#[tokio::test(flavor = "multi_thread")]
async fn task_admission_cannot_cross_a_profile_switch() {
    let f = fixture().await;
    let old_settings = f.state.settings();
    let old_pool = f.state.pool();
    let dest = root(&f).join("slow-destination");
    std::fs::create_dir(&dest).unwrap();
    std::fs::write(dest.join("config.yaml"), "{}\n").unwrap();
    let pool = omoide_db::connect(&dest.join("database/omoide.db"))
        .await
        .unwrap();
    let transaction = pool.begin_with("BEGIN IMMEDIATE").await.unwrap();
    let request = axum::http::Request::post("/api/config/profiles/switch")
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .body(axum::body::Body::from(json!({"path": dest}).to_string()))
        .unwrap();
    let router = f.app();
    let switching = tokio::spawn(tower::ServiceExt::oneshot(router, request));

    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let (status, _, _) = f
                .json("POST", "/api/tasks/nonexistent/resume", Value::Null)
                .await;
            if status == StatusCode::CONFLICT {
                break;
            }
            assert_eq!(status, StatusCode::NOT_FOUND);
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("switch didn't acquire the profile gate");
    assert_eq!(
        f.json("POST", "/api/tasks/process_media", Value::Null)
            .await
            .0,
        StatusCode::CONFLICT
    );
    transaction.rollback().await.unwrap();
    assert_eq!(
        switching.await.unwrap().unwrap().status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(count(&f, "SELECT count(*) FROM processingtask").await, 0);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM processingtask")
            .fetch_one(&old_pool)
            .await
            .unwrap(),
        0
    );
    let (code, _, reply) = f.json("POST", "/api/config/", json!({
        "settings": old_settings.to_api_json(), "expected_profile": old_settings.general.data_dir,
    })).await;
    assert_eq!(code, StatusCode::CONFLICT, "{reply}");
    assert_eq!(
        std::fs::read_to_string(dest.join("config.yaml")).unwrap(),
        "{}\n"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_settings_commit_restores_the_config_and_keeps_all_records() {
    let f = fixture().await;
    let settings = f.state.settings();
    let lib = &settings.general.media_dirs[0].path;
    std::fs::create_dir_all(lib).unwrap();
    omoide_config::save_settings(&settings, &settings.general.data_dir).unwrap();
    let path = settings.general.data_dir.join("config.yaml");
    let original = std::fs::read(&path).unwrap();
    let pool = f.state.pool();
    sqlx::query("UPDATE media SET path = ? WHERE id = 1")
        .bind(lib.join("photo.jpg").to_string_lossy().as_ref())
        .execute(&pool)
        .await
        .unwrap();
    sqlx::raw_sql("CREATE TABLE deferred_check (tag_id INTEGER REFERENCES tag(id) DEFERRABLE INITIALLY DEFERRED);
        CREATE TRIGGER fail_config_commit AFTER DELETE ON media BEGIN INSERT INTO deferred_check VALUES (9999); END;")
        .execute(&pool).await.unwrap();
    let mut changed = settings.to_api_json();
    changed["general"]["media_dirs"] = json!([]);
    let payload = json!({"settings": changed, "acknowledge_media_dir_removals": true});
    let (code, _, reply) = f.json("POST", "/api/config/", payload.clone()).await;
    assert_eq!(code, StatusCode::SERVICE_UNAVAILABLE, "{reply}");
    assert_eq!(std::fs::read(&path).unwrap(), original);
    assert_eq!(f.state.settings(), settings);
    assert_eq!(count(&f, "SELECT count(*) FROM media").await, 4);

    sqlx::query("DROP TRIGGER fail_config_commit")
        .execute(&pool)
        .await
        .unwrap();
    let (code, _, reply) = f.json("POST", "/api/config/", payload).await;
    assert_eq!(code, StatusCode::OK, "{reply}");
    assert!(f.state.settings().general.media_dirs.is_empty());
    assert_eq!(count(&f, "SELECT count(*) FROM media").await, 3);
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
