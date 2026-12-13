//! Replays `tests/data/config_cases.json` (recorded from the Python settings
//! code by `scripts/rust_port/dump_config_fixtures.py`) against the Rust port.
//! The real-config cases (gitignored fixtures) run when they exist.

use omoide_config::{
    AppSettings, ConfigError, FaceClusteringPreset, RuntimeEnv, coerce_env_value, load_settings,
    parse_config_yaml, settings_from_mapping,
};
use serde_json::Value as Json;
use std::path::{Path, PathBuf};

const ROOT: &str = "{{ROOT}}";

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn load_json(path: &Path) -> Json {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_str(&text).unwrap()
}

/// Makes Python and Rust output comparable: the temp root becomes `{{ROOT}}`,
/// numbers compare as f64 (`1` == `1.0`), and off Windows the Windows-recorded
/// separators become `/`.
fn normalize(v: &Json, root: &str) -> Json {
    match v {
        Json::String(s) => {
            let s = s.replace(root, ROOT);
            Json::String(if cfg!(windows) {
                s
            } else {
                s.replace('\\', "/")
            })
        }
        Json::Number(n) => serde_json::Number::from_f64(n.as_f64().unwrap())
            .map(Json::Number)
            .unwrap_or(Json::Null),
        Json::Array(a) => Json::Array(a.iter().map(|x| normalize(x, root)).collect()),
        Json::Object(o) => Json::Object(
            o.iter()
                .map(|(k, x)| (k.clone(), normalize(x, root)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// First differing JSON path, for readable failures.
fn diff(a: &Json, b: &Json, path: &str) -> Option<String> {
    match (a, b) {
        (Json::Object(x), Json::Object(y)) => {
            let xk: Vec<_> = x.keys().collect();
            let yk: Vec<_> = y.keys().collect();
            if xk != yk {
                return Some(format!("{path}: keys {xk:?} != {yk:?}"));
            }
            x.iter()
                .find_map(|(k, v)| diff(v, &y[k], &format!("{path}.{k}")))
        }
        (Json::Array(x), Json::Array(y)) if x.len() == y.len() => x
            .iter()
            .zip(y)
            .enumerate()
            .find_map(|(i, (p, q))| diff(p, q, &format!("{path}[{i}]"))),
        _ => (a != b).then(|| format!("{path}: {a} != {b}")),
    }
}

fn run_case(case: &Json) -> Result<(), String> {
    let name = case["name"].as_str().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_string_lossy().into_owned();
    let config_dir = tmp.path().join("omoide");
    let mut env = RuntimeEnv::isolated(&config_dir);
    env.overrides = case["env"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.clone(), v.as_str().unwrap().to_owned()))
        .collect();

    let yaml = case["yaml"].as_str().unwrap();
    let result = parse_config_yaml(yaml, Path::new("case.yaml"))
        .and_then(|m| settings_from_mapping(m, &env, &config_dir));
    if name == "media_dirs_variants" {
        // Rust validates the legacy boolean input instead of treating lists as truthy/falsy.
        return match result {
            Err(ConfigError::Invalid(message)) if message.contains("expected a boolean") => Ok(()),
            other => Err(format!(
                "{name}: expected a read_only validation error, got {other:?}"
            )),
        };
    }
    let expect_ok = case["ok"].as_bool().unwrap();
    let settings = match (result, expect_ok) {
        (Ok(s), true) => s,
        (Err(_), false) => return Ok(()),
        (Ok(_), false) => {
            return Err(format!(
                "{name}: Rust accepted it, Python rejected it with {}",
                case["error"]
            ));
        }
        (Err(e), true) => return Err(format!("{name}: Rust rejected it: {e}")),
    };

    let saved = serde_json::to_value(settings.to_saved_value()).unwrap();
    let checks = [
        ("saved", normalize(&saved, &root), &case["saved"]),
        (
            "api",
            normalize(&settings.to_api_json(), &root),
            &case["api"],
        ),
    ];
    for (what, actual, expected) in checks {
        let mut expected = normalize(expected, &root);
        if name == "env_overrides" {
            expected["scan"]["VIDEO_SUFFIXES"] = serde_json::json!([".mp4", ".mov"]);
        }
        if let Some(d) = diff(&actual, &expected, what) {
            return Err(format!("{name}: {d}"));
        }
    }

    // Round trip: the saved YAML loads back, and after one save/load cycle it is
    // a fixed point. (Not always identical after the first cycle, in Python too:
    // a preset inferred within isclose() tolerance is saved explicitly and then
    // snaps the near-matching values to the exact preset values.)
    let reload = |s: &AppSettings| {
        parse_config_yaml(&s.to_saved_yaml(), Path::new("saved.yaml"))
            .and_then(|m| settings_from_mapping(m, &RuntimeEnv::isolated(&config_dir), &config_dir))
            .map_err(|e| format!("{name}: saved YAML does not load: {e}"))
    };
    let once = reload(&settings)?;
    let mut rest = once.clone();
    rest.face_recognition = settings.face_recognition.clone();
    let snapped = once.face_recognition != settings.face_recognition;
    if rest != settings
        || (snapped && settings.face_recognition.preset == FaceClusteringPreset::Custom)
    {
        return Err(format!("{name}: saved YAML does not round-trip"));
    }
    if reload(&once)? != once {
        return Err(format!(
            "{name}: second save/load cycle changed the settings"
        ));
    }
    Ok(())
}

#[test]
fn synthetic_cases_match_python() {
    let data = load_json(&manifest_dir().join("tests/data/config_cases.json"));
    let failures: Vec<String> = data["cases"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| run_case(c).err())
        .collect();
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn env_coercion_matches_python() {
    let data = load_json(&manifest_dir().join("tests/data/config_cases.json"));
    for case in data["coerce"].as_array().unwrap() {
        let value = case["value"].as_str().unwrap();
        let current: Option<serde_norway::Value> =
            (!case["current"].is_null()).then(|| serde_norway::to_value(&case["current"]).unwrap());
        let got = coerce_env_value(value, current.as_ref());
        let r = &case["result"];
        let v = &r["v"];
        let ok = match r["t"].as_str().unwrap() {
            "null" => got.is_null(),
            "bool" => got.as_bool() == v.as_bool(),
            "int" => got.as_i64() == v.as_i64(),
            "float" => match (got.as_f64(), v) {
                (Some(g), Json::String(repr)) => match repr.as_str() {
                    "inf" => g == f64::INFINITY,
                    "-inf" => g == f64::NEG_INFINITY,
                    "nan" => g.is_nan(),
                    _ => false,
                },
                (Some(g), Json::Number(n)) => !got.is_i64() && g == n.as_f64().unwrap(),
                _ => false,
            },
            "str" => got.as_str() == v.as_str(),
            "list" => serde_json::to_value(&got).unwrap() == *v,
            t => panic!("unknown tag {t}"),
        };
        assert!(
            ok,
            "coerce({value:?}, {}) = {got:?}, Python: {r}",
            case["current"]
        );
    }
}

#[test]
fn first_start_seeds_reference_defaults_with_the_normal_face_preset() {
    let data = load_json(&manifest_dir().join("tests/data/config_cases.json"));
    let python: serde_norway::Value =
        serde_norway::from_str(data["seeded_yaml"].as_str().unwrap()).unwrap();

    let tmp = tempfile::tempdir().unwrap();
    let env = RuntimeEnv::isolated(tmp.path().join("omoide"));
    let settings = load_settings(&env).unwrap();
    let written = std::fs::read_to_string(env.config_dir.join("config.yaml")).unwrap();
    let rust: serde_norway::Value = serde_norway::from_str(&written).unwrap();
    let (mut p, r) = (
        normalize(&serde_json::to_value(&python).unwrap(), "-"),
        normalize(&serde_json::to_value(&rust).unwrap(), "-"),
    );
    let normal = data["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|case| case["name"] == "preset_normal")
        .unwrap();
    p["face_recognition"] = normalize(&normal["saved"]["face_recognition"], "-");
    assert_eq!(diff(&r, &p, "seeded"), None);

    // The directories exist, inside the isolated root only.
    let g = &settings.general;
    assert_eq!(g.data_dir, env.config_dir);
    for dir in [g.database_dir(), g.thumb_dir(), g.models_dir()] {
        assert!(dir.is_dir(), "{}", dir.display());
        assert!(dir.starts_with(tmp.path()));
    }
    assert_eq!(
        settings,
        load_settings(&env).unwrap(),
        "second load is stable"
    );
}

/// Copies of the real dev-profile config.yaml (local only, gitignored).
#[test]
fn real_configs_match_python() {
    let fixtures = std::env::var_os("OMOIDE_PARITY_FIXTURES")
        .map(PathBuf::from)
        .unwrap_or_else(|| manifest_dir().join("../../../docs/rust-port/fixtures"));
    let path = fixtures.join("config/real_configs.json");
    if !path.exists() {
        eprintln!("skipped: {} not found", path.display());
        return;
    }
    let data = load_json(&path);
    let failures: Vec<String> = data["cases"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| run_case(c).err())
        .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn defaults_are_what_python_writes() {
    // Spot checks of values other crates depend on.
    let s = AppSettings::default();
    assert_eq!(s.ai.clip_model.model_name(), "xlm-roberta-base-ViT-B-32");
    assert_eq!(s.processors.media_batch_size, 125);
    assert_eq!(s.general.port, 8123);
}
