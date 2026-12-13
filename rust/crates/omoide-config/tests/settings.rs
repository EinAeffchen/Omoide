use std::path::Path;

use omoide_config::{
    AppSettings, ConfigError, FaceClusteringPreset, RAW_SUFFIXES, RuntimeEnv,
    file_settings_for_save, load_profile_settings, parse_config_yaml, settings_from_mapping,
};
use serde_json::json;

#[test]
fn suffix_overrides_replace_yaml_lists() {
    let path = Path::new("config.yaml");
    let mut env = RuntimeEnv::isolated("profile");
    for yaml in [
        "scan:\n  VIDEO_SUFFIXES: [.mp4]\n  IMAGE_SUFFIXES: [.jpg]",
        "",
    ] {
        let stored = parse_config_yaml(yaml, path).unwrap();
        for (raw, expected) in [
            (".one", vec![".one"]),
            (" .one, .two, ", vec![".one", ".two"]),
            ("", vec![]),
        ] {
            env.overrides = vec![
                ("OMOIDE_SCAN__VIDEO_SUFFIXES".into(), raw.into()),
                ("OMOIDE_SCAN__IMAGE_SUFFIXES".into(), raw.into()),
            ];
            let effective = settings_from_mapping(stored.clone(), &env, &env.config_dir).unwrap();
            assert_eq!(effective.scan.video_suffixes, expected);
            assert_eq!(
                effective.scan.image_suffixes,
                [expected.as_slice(), &RAW_SUFFIXES].concat()
            );
        }
    }
}

#[test]
fn media_directory_paths_and_permissions_are_validated() {
    let path = Path::new("config.yaml");
    let env = RuntimeEnv::isolated("profile");
    let parse = |yaml: &str| {
        settings_from_mapping(
            parse_config_yaml(yaml, path).unwrap(),
            &env,
            &env.config_dir,
        )
    };
    let valid = parse("general:\n  media_dirs:\n  - photos\n  - {dir: scans, read_only: 'false'}\n  - {path: '', value: video, read_only: 'yes'}\n  - {path: raw, read_only: 1}\n").unwrap();
    let dirs: Vec<_> = valid
        .general
        .media_dirs
        .iter()
        .map(|dir| (dir.path.as_path(), dir.read_only))
        .collect();
    assert_eq!(
        dirs,
        [
            (Path::new("photos"), false),
            (Path::new("scans"), false),
            (Path::new("video"), true),
            (Path::new("raw"), true)
        ]
    );

    for entry in [
        "''",
        "'  '",
        "{path: ''}",
        "{path: '', value: ''}",
        "{value: '  '}",
    ] {
        let yaml = format!("general:\n  media_dirs:\n  - {entry}\n");
        assert!(
            matches!(parse(&yaml), Err(ConfigError::Invalid(message)) if message.contains("path must not be blank")),
            "{entry}"
        );
    }
    for read_only in [json!("maybe"), json!([]), json!(null)] {
        let settings =
            json!({"general": {"media_dirs": [{"path": "photos", "read_only": read_only}]}});
        assert!(AppSettings::from_json_value(settings).is_err());
    }
    assert!(AppSettings::from_json_value(json!({"general": {"media_dirs": [" "]}})).is_err());
}

#[test]
fn unrelated_save_keeps_inferred_face_thresholds() {
    let path = Path::new("config.yaml");
    let env = RuntimeEnv::isolated("profile");
    let stored = parse_config_yaml("face_recognition: {preset: normal}", path).unwrap();
    let normal = settings_from_mapping(stored, &env, &env.config_dir).unwrap();
    let mut stored = normal.to_saved_value();
    let face = stored["face_recognition"].as_mapping_mut().unwrap();
    face.shift_remove("preset");
    face["cw_threshold"] = (normal.face_recognition.cw_threshold + 0.00001).into();

    let current = settings_from_mapping(stored.clone(), &env, &env.config_dir).unwrap();
    assert_eq!(
        current.face_recognition.preset,
        FaceClusteringPreset::Normal
    );
    let mut draft = current.to_api_json();
    draft["general"]["meme_mode"] = json!(true);
    let incoming = AppSettings::from_json_value(draft).unwrap();
    let file = file_settings_for_save(&incoming, &current, &stored, &env);
    let reloaded = settings_from_mapping(file, &env, &env.config_dir).unwrap();
    assert_eq!(reloaded.face_recognition, current.face_recognition);
    assert!(reloaded.general.meme_mode);
}

#[test]
fn first_load_only_seeds_file_defaults() {
    let profile = tempfile::tempdir().unwrap();
    let mut env = RuntimeEnv::isolated(profile.path());
    env.is_docker = true;
    env.overrides = vec![
        ("OMOIDE_GENERAL__PORT".into(), "9000".into()),
        ("OMOIDE_GENERAL__PRESENTATION_MODE".into(), "true".into()),
        ("OMOIDE_FACE_RECOGNITION__PRESET".into(), "strict".into()),
    ];
    let effective = load_profile_settings(&env, profile.path()).unwrap();
    assert_eq!(effective.general.port, 9000);
    assert!(effective.general.presentation_mode);
    assert_eq!(
        effective.general.media_dirs[0].path,
        Path::new("/app/media")
    );
    assert_eq!(
        effective.face_recognition.preset,
        FaceClusteringPreset::Strict
    );

    let path = profile.path().join("config.yaml");
    let seed = std::fs::read_to_string(&path).unwrap();
    let stored = parse_config_yaml(&seed, &path).unwrap();
    assert_eq!(stored, AppSettings::new_profile_defaults().to_saved_value());
    assert_eq!(
        effective,
        load_profile_settings(&env, profile.path()).unwrap()
    );

    let desktop = RuntimeEnv::isolated(profile.path());
    let restored = load_profile_settings(&desktop, profile.path()).unwrap();
    assert_eq!(restored.general.port, 8123);
    assert!(!restored.general.presentation_mode);
    assert!(restored.general.media_dirs.is_empty());
    assert_eq!(
        restored.face_recognition.preset,
        FaceClusteringPreset::Normal
    );

    let mut stored = stored;
    stored["general"]["media_dirs"] = omoide_config::yaml::from_str("[photos]").unwrap();
    let file = file_settings_for_save(&effective, &effective, &stored, &env);
    assert_eq!(
        file["general"]["media_dirs"],
        stored["general"]["media_dirs"]
    );
}
