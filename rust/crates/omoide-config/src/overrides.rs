//! Generic `OMOIDE_<SECTION>__<KEY>=value` overrides (`_apply_env_overrides`,
//! `_coerce_env_value` in `app/config/__init__.py`).

use serde_norway::{Mapping, Value};

pub(crate) fn override_path(key: &str) -> Option<Vec<String>> {
    let rest = key.strip_prefix(crate::env::ENV_PREFIX)?;
    let mut path: Vec<String> = rest.split("__").map(str::to_lowercase).collect();
    if let [section, field] = path.as_mut_slice()
        && section == "scan"
        && matches!(field.as_str(), "video_suffixes" | "image_suffixes")
    {
        field.make_ascii_uppercase();
    }
    Some(path)
}

/// `_coerce_env_value(value, current_value)`.
pub fn coerce_env_value(raw: &str, current: Option<&Value>) -> Value {
    let trimmed = raw.trim();

    if matches!(current, Some(Value::Sequence(_))) || trimmed.contains(',') {
        if trimmed.is_empty() {
            return Value::Sequence(Vec::new());
        }
        return Value::Sequence(
            trimmed
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| Value::String(s.to_owned()))
                .collect(),
        );
    }

    match trimmed.to_lowercase().as_str() {
        "true" => return Value::Bool(true),
        "false" => return Value::Bool(false),
        "null" => return Value::Null,
        _ => {}
    }
    if !trimmed.contains('_')
        && let Ok(i) = trimmed.parse::<i64>()
    {
        return Value::Number(i.into());
    }
    if let Some(f) = py_float(trimmed) {
        return Value::Number(f.into());
    }
    Value::String(trimmed.to_owned())
}

/// Python's `float(str)`: Rust's parser plus single `_` between digits.
fn py_float(s: &str) -> Option<f64> {
    if s.contains('_') {
        let b = s.as_bytes();
        for (i, &c) in b.iter().enumerate() {
            if c == b'_' {
                let before = i.checked_sub(1).map(|j| b[j]);
                let after = b.get(i + 1).copied();
                if !(before.is_some_and(|x| x.is_ascii_digit())
                    && after.is_some_and(|x| x.is_ascii_digit()))
                {
                    return None;
                }
            }
        }
        return s.replace('_', "").parse().ok();
    }
    s.parse().ok()
}

/// Applies `(name, value)` pairs (already filtered to the `OMOIDE_` prefix) to
/// the raw config tree, creating or replacing non-mapping sections on the way.
pub fn apply_env_overrides(config: &mut Mapping, vars: &[(String, String)]) {
    for (key, raw) in vars {
        let Some(segments) = override_path(key) else {
            continue;
        };
        let (last, parents) = segments
            .split_last()
            .expect("split yields at least one item");
        let mut target = &mut *config;
        for segment in parents {
            let k = Value::String(segment.clone());
            if !matches!(target.get(&k), Some(Value::Mapping(_))) {
                target.insert(k.clone(), Value::Mapping(Mapping::new()));
            }
            target = match target.get_mut(&k) {
                Some(Value::Mapping(m)) => m,
                _ => unreachable!("inserted above"),
            };
        }
        let k = Value::String(last.clone());
        let value = match (parents, last.as_str()) {
            ([section], "VIDEO_SUFFIXES" | "IMAGE_SUFFIXES") if section == "scan" => {
                coerce_env_value(raw, Some(&Value::Sequence(Vec::new())))
            }
            _ => coerce_env_value(raw, target.get(&k)),
        };
        target.insert(k, value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coercion_basics() {
        assert_eq!(coerce_env_value(" TRUE ", None), Value::Bool(true));
        assert_eq!(coerce_env_value("007", None), Value::Number(7.into()));
        assert_eq!(
            coerce_env_value("1_000", None),
            Value::Number(1000.0.into())
        );
        assert_eq!(coerce_env_value("_1", None), Value::String("_1".into()));
        assert_eq!(
            coerce_env_value("", Some(&Value::Sequence(vec![]))),
            Value::Sequence(vec![])
        );
    }

    #[test]
    fn overrides_create_sections() {
        let mut m = Mapping::new();
        m.insert("scan".into(), Value::Number(5.into()));
        apply_env_overrides(&mut m, &[("OMOIDE_SCAN__AUTO_SCAN".into(), "true".into())]);
        let scan = m.get("scan").and_then(Value::as_mapping).unwrap();
        assert_eq!(scan.get("auto_scan"), Some(&Value::Bool(true)));
    }
}
