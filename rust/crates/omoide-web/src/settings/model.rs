use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;

#[derive(Clone, PartialEq, Deserialize)]
pub struct OptionDef {
    pub value: String,
    pub label: String,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct FieldDef {
    pub section: String,
    pub key: String,
    pub label: String,
    pub kind: String,
    pub help: String,
    pub options: Vec<OptionDef>,
    #[serde(default)]
    pub integer: bool,
    #[serde(default)]
    pub nullable: bool,
    #[serde(default)]
    pub min: Option<f64>,
    #[serde(default)]
    pub max: Option<f64>,
    #[serde(default)]
    pub processor: bool,
}
pub fn fields() -> Vec<FieldDef> {
    serde_json::from_str(include_str!("fields.json")).expect("settings field metadata")
}
pub fn presets() -> Value {
    serde_json::from_str(include_str!("face-presets.json")).expect("reference face presets")
}
pub fn normal_path(raw: &str) -> String {
    let s = raw.trim().replace('\\', "/");
    let windows = s.as_bytes().get(1) == Some(&b':') || s.starts_with("//");
    let mut value = s
        .split('/')
        .filter(|v| !v.is_empty())
        .collect::<Vec<_>>()
        .join("/");
    if s.starts_with('/') {
        value.insert(0, '/');
    }
    if windows {
        value.make_ascii_lowercase();
    }
    value
}
pub fn sanitize_dirs(draft: &mut Value) {
    let Some(dirs) = draft["general"]["media_dirs"].as_array_mut() else {
        return;
    };
    let mut seen = HashSet::new();
    dirs.retain_mut(|dir| {
        let path = dir["path"].as_str().unwrap_or_default().trim().to_owned();
        dir["path"] = json!(path);
        dir["read_only"] = json!(dir["read_only"].as_bool().unwrap_or_default());
        !path.is_empty() && seen.insert(path)
    });
}
pub fn paths(draft: &Value) -> Vec<String> {
    draft["general"]["media_dirs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v["path"].as_str())
        .map(normal_path)
        .filter(|v| !v.is_empty())
        .collect()
}
pub fn parse_input(field: &FieldDef, raw: &str) -> Result<Value, String> {
    match field.kind.as_str() {
        "number" => {
            let value = raw
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite())
                .ok_or(crate::i18n::text("Enter a finite number."))?;
            if field.integer && value.fract() != 0.0 {
                return Err(crate::i18n::text("Enter a whole number.").into());
            }
            if field.min.is_some_and(|min| value < min) || field.max.is_some_and(|max| value > max)
            {
                return Err(crate::i18n::text("Value is outside the allowed range.").into());
            }
            Ok(if field.integer {
                json!(value as i64)
            } else {
                json!(value)
            })
        }
        "list" => Ok(json!(
            raw.split(',')
                .map(|v| v.trim())
                .filter(|v| !v.is_empty())
                .map(|v| if field.key.ends_with("SUFFIXES") {
                    let lower = v.to_lowercase();
                    if lower.starts_with('.') {
                        lower
                    } else {
                        format!(".{lower}")
                    }
                } else {
                    v.to_owned()
                })
                .collect::<Vec<_>>()
        )),
        _ => Ok(if field.nullable && raw.is_empty() {
            Value::Null
        } else {
            json!(raw)
        }),
    }
}
pub fn set_value(draft: &mut Value, section: &str, key: &str, value: Value) {
    draft[section][key] = value;
    if section == "general" && key == "enable_people" && draft[section][key] == false {
        draft["processors"]["face_processor_active"] = json!(false);
    }
    if section == "processors"
        && key == "image_embedding_processor_active"
        && draft[section][key] == false
    {
        draft["tagging"]["auto_tagging"] = json!(false);
    }
    if section == "face_recognition" && key != "face_detection_model" {
        draft[section]["preset"] = json!("custom");
    }
}
pub fn show_field(field: &FieldDef, draft: &Value, mode: &str) -> bool {
    let binary = draft["general"]["is_binary"].as_bool().unwrap_or_default();
    let docker = draft["general"]["is_docker"].as_bool().unwrap_or_default();
    if field.section == "general" && binary && ["port", "domain"].contains(&field.key.as_str()) {
        return false;
    }
    if field.key == "ram_model_path" && draft["tagging"]["backend"] != "hybrid" {
        return false;
    }
    if field.section == "face_recognition" {
        if field.key == "face_detection_model" {
            return true;
        }
        if mode != "manual" {
            return false;
        }
        if field.key.starts_with("cw_") && !binary {
            return false;
        }
        if field.key.starts_with("hdbscan_") && !docker {
            return false;
        }
        if field.key == "face_sharpness_min_variance"
            && draft["face_recognition"]["face_sharpness_filter_enabled"] != true
        {
            return false;
        }
    }
    true
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn descriptors_and_presets_match_the_shared_settings_schema() {
        let defaults = serde_json::to_value(omoide_types::AppSettings::default()).unwrap();
        let mut keys = HashSet::new();
        for field in fields() {
            assert!(
                defaults[&field.section].get(&field.key).is_some(),
                "{}.{}",
                field.section,
                field.key
            );
            assert!(keys.insert((field.section, field.key, field.processor)));
        }
        for (key, preset) in presets().as_object().unwrap() {
            let mut settings = defaults.clone();
            for (field, value) in preset.as_object().unwrap() {
                settings["face_recognition"][field] = value.clone();
            }
            settings["face_recognition"]["preset"] = json!(key);
            assert!(serde_json::from_value::<omoide_types::AppSettings>(settings).is_ok());
        }
    }
    #[test]
    fn directory_acknowledgements_preserve_unix_case_and_windows_equivalence() {
        assert_eq!(normal_path(" C:\\Photos\\ "), normal_path("c:/photos"));
        assert_ne!(normal_path("/Photos"), normal_path("/photos"));
        let mut v = json!({"general":{"media_dirs":[{"path":" /photos "},{"path":"/photos","read_only":true},{"path":""}]}});
        sanitize_dirs(&mut v);
        assert_eq!(v["general"]["media_dirs"].as_array().unwrap().len(), 1);
    }
    #[test]
    fn inputs_preserve_numeric_validation_and_suffix_normalization() {
        let fields = fields();
        let number = fields
            .iter()
            .find(|f| f.key == "person_relationship_max_nodes")
            .unwrap();
        assert!(parse_input(number, "NaN").is_err());
        assert!(parse_input(number, "0").is_err());
        assert!(parse_input(number, "1.2").is_err());
        let suffixes = fields.iter().find(|f| f.key == "IMAGE_SUFFIXES").unwrap();
        assert_eq!(
            parse_input(suffixes, "jpg, .HEIC, png, ").unwrap(),
            json!([".jpg", ".heic", ".png"])
        );
    }
}
