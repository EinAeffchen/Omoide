//! YAML text that YAML 1.1 readers (PyYAML, the Python app) read back the same.
//!
//! `serde_norway` follows YAML 1.2 and leaves strings such as `off` or `yes`
//! unquoted, but YAML 1.1 reads them as booleans: the Python app then fails
//! to start on a config.yaml the Rust app saved (`video.auto_convert: off`
//! became `False`, F361). PyYAML's own dumper quotes them, so this matches the
//! files Python wrote.

use serde::Serialize;

/// Plain scalars YAML 1.1 reads as booleans but YAML 1.2 reads as strings.
/// (`true`/`false`/`null` and numbers are already quoted by `serde_norway`.)
const YAML11_BOOL_WORDS: [&str; 16] = [
    "y", "Y", "yes", "Yes", "YES", "n", "N", "no", "No", "NO", "on", "On", "ON", "off", "Off",
    "OFF",
];

/// `serde_norway::to_string` with YAML 1.1 boolean words quoted.
pub fn to_yaml_string<T: ?Sized + Serialize>(value: &T) -> Result<String, serde_norway::Error> {
    serde_norway::to_string(value).map(|text| quote_yaml11_words(&text))
}

fn quoted(word: &str) -> String {
    if YAML11_BOOL_WORDS.contains(&word) {
        format!("'{word}'")
    } else {
        word.to_owned()
    }
}

/// Quotes plain keys and values that are YAML 1.1 boolean words. Lines inside
/// block scalars (`|`, `>`) are left alone.
fn quote_yaml11_words(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    let mut block_parent: Option<usize> = None;
    for line in text.split_inclusive('\n') {
        let (body, newline) = match line.strip_suffix('\n') {
            Some(body) => (body, "\n"),
            None => (line, ""),
        };
        let indent = body.len() - body.trim_start_matches(' ').len();
        if let Some(parent) = block_parent {
            if body.trim().is_empty() || indent > parent {
                out.push_str(line);
                continue;
            }
            block_parent = None;
        }
        out.push_str(&body[..indent]);
        let mut rest = &body[indent..];
        let mut item = false;
        while let Some(after) = rest.strip_prefix("- ") {
            out.push_str("- ");
            rest = after;
            item = true;
        }
        let value = if let Some(i) = rest.find(": ") {
            out.push_str(&quoted(&rest[..i]));
            out.push_str(": ");
            &rest[i + 2..]
        } else if let Some(key) = rest.strip_suffix(':') {
            out.push_str(&quoted(key));
            out.push(':');
            ""
        } else if item {
            rest
        } else {
            out.push_str(rest);
            out.push_str(newline);
            continue;
        };
        if value.starts_with('|') || value.starts_with('>') {
            block_parent = Some(indent);
        }
        out.push_str(&quoted(value));
        out.push_str(newline);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_norway::{Mapping, Value};

    #[test]
    fn yaml11_boolean_words_are_quoted() {
        let mut video = Mapping::new();
        video.insert("auto_convert".into(), "off".into());
        video.insert("convert_on_the_fly".into(), false.into());
        video.insert("label".into(), "offline".into());
        let mut root = Mapping::new();
        root.insert("video".into(), Value::Mapping(video));
        root.insert("on".into(), "yes".into());
        root.insert(
            "words".into(),
            Value::Sequence(vec!["no".into(), "y".into(), "maybe".into()]),
        );
        root.insert("text".into(), "first\noff\n- no\nlast".into());

        let text = to_yaml_string(&root).unwrap();
        assert!(text.contains("auto_convert: 'off'\n"), "{text}");
        assert!(text.contains("convert_on_the_fly: false\n"), "{text}");
        assert!(text.contains("label: offline\n"), "{text}");
        assert!(text.contains("'on': 'yes'\n"), "{text}");
        assert!(text.contains("- 'no'\n- 'y'\n- maybe\n"), "{text}");
        assert!(
            text.contains("\n  off\n  - no\n"),
            "block scalar untouched: {text}"
        );
        let back: Mapping = serde_norway::from_str(&text).unwrap();
        assert_eq!(back, root);
    }

    #[test]
    fn sequences_of_mappings_are_quoted() {
        let mut entry = Mapping::new();
        entry.insert("path".into(), "no".into());
        entry.insert("mode".into(), "off".into());
        let root: Mapping = [(
            "media_dirs".into(),
            Value::Sequence(vec![Value::Mapping(entry)]),
        )]
        .into_iter()
        .collect();
        let text = to_yaml_string(&root).unwrap();
        assert_eq!(text, "media_dirs:\n- path: 'no'\n  mode: 'off'\n");
        let back: Mapping = serde_norway::from_str(&text).unwrap();
        assert_eq!(back, root);
    }
}
