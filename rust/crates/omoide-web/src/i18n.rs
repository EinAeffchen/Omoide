//! Offline UI translations. English source strings are stable catalog keys.
//! Translate at the rendering boundary; API values and user content stay intact.
use dioxus::prelude::*;
use std::{collections::HashMap, sync::OnceLock};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Language {
    #[default]
    English,
    German,
    Japanese,
    Spanish,
}

impl Language {
    pub const ALL: [Self; 4] = [Self::English, Self::German, Self::Japanese, Self::Spanish];

    pub fn code(self) -> &'static str {
        match self {
            Self::English => "en",
            Self::German => "de",
            Self::Japanese => "ja",
            Self::Spanish => "es",
        }
    }

    pub fn native_name(self) -> &'static str {
        match self {
            Self::English => "English",
            Self::German => "Deutsch",
            Self::Japanese => "日本語",
            Self::Spanish => "Español",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        match code.split(['-', '_']).next()?.to_ascii_lowercase().as_str() {
            "en" => Some(Self::English),
            "de" => Some(Self::German),
            "ja" => Some(Self::Japanese),
            "es" => Some(Self::Spanish),
            _ => None,
        }
    }

    pub fn load() -> Self {
        if let Some(saved) = crate::library::preference("language")
            && let Some(language) = Self::from_code(&saved)
        {
            return language;
        }
        #[cfg(target_arch = "wasm32")]
        if let Some(window) = web_sys::window() {
            let languages = window.navigator().languages();
            for code in languages.iter().filter_map(|value| value.as_string()) {
                if let Some(language) = Self::from_code(&code) {
                    return language;
                }
            }
        }
        Self::English
    }

    pub fn apply(self) {
        #[cfg(target_arch = "wasm32")]
        if let Some(root) = web_sys::window()
            .and_then(|window| window.document())
            .and_then(|document| document.document_element())
        {
            let _ = root.set_attribute("lang", self.code());
        }
    }
}

type Catalog = HashMap<String, String>;
fn catalog(language: Language) -> Option<&'static Catalog> {
    static DE: OnceLock<Catalog> = OnceLock::new();
    static JA: OnceLock<Catalog> = OnceLock::new();
    static ES: OnceLock<Catalog> = OnceLock::new();
    let (cache, source) = match language {
        Language::English => return None,
        Language::German => (&DE, include_str!("../locales/de.json")),
        Language::Japanese => (&JA, include_str!("../locales/ja.json")),
        Language::Spanish => (&ES, include_str!("../locales/es.json")),
    };
    Some(cache.get_or_init(|| serde_json::from_str(source).expect("valid translation catalog")))
}

pub fn translate(language: Language, source: &str) -> &str {
    catalog(language)
        .and_then(|catalog| catalog.get(source))
        .map(String::as_str)
        .unwrap_or(source)
}

/// Reading the context signal subscribes the rendering component to changes.
/// A missing provider (e.g. a standalone component test) defaults to English.
pub fn text(source: &str) -> &str {
    if dioxus::core::Runtime::try_current()
        .and_then(|runtime| runtime.try_current_scope_id())
        .is_none()
    {
        return source;
    }
    let language = try_consume_context::<Signal<Language>>()
        .map(|language| language())
        .unwrap_or_default();
    translate(language, source)
}

pub fn t(source: &str) -> String {
    text(source).to_owned()
}

/// Named placeholders may move in a translation. Values are inserted once,
/// without interpreting braces in filenames, names, or server error messages.
pub fn tr(source: &str, values: &[(&str, String)]) -> String {
    interpolate(&t(source), values)
}

fn interpolate(template: &str, values: &[(&str, String)]) -> String {
    let mut result = String::new();
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        result.push_str(&rest[..start]);
        let Some(end) = rest[start..].find('}').map(|end| start + end) else {
            result.push_str(&rest[start..]);
            return result;
        };
        let name = &rest[start + 1..end];
        if let Some((_, value)) = values.iter().find(|(key, _)| *key == name) {
            result.push_str(value);
        } else {
            result.push_str(&rest[start..=end]);
        }
        rest = &rest[end + 1..];
    }
    result.push_str(rest);
    result
}

#[component]
pub fn LanguageSelector() -> Element {
    let mut language = use_context::<Signal<Language>>();
    rsx! {
        label { class: "language-selector select-chevron",
            span { class: "sr-only", {t("Language")} }
            select {
                aria_label: t("Language"),
                value: language().code(),
                onchange: move |event| {
                    if let Some(next) = Language::from_code(&event.value()) {
                        crate::library::save_preference("language", next.code());
                        language.set(next);
                    }
                },
                for option in Language::ALL {
                    option { value: option.code(), lang: option.code(),
                        selected: option == language(), "{option.native_name()}" }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regional_languages_and_unsupported_languages() {
        for (code, expected) in [
            ("de-DE", Language::German),
            ("ja-JP", Language::Japanese),
            ("es_MX", Language::Spanish),
            ("EN-gb", Language::English),
        ] {
            assert_eq!(Language::from_code(code), Some(expected));
        }
        assert_eq!(Language::from_code("fr"), None);
        assert_eq!(Language::from_code(""), None);
    }

    #[test]
    fn translated_templates_reorder_values_without_translating_content() {
        assert_eq!(t("Your library"), "Your library");
        let values = [("name", "{count} & <photo>".into()), ("count", "3".into())];
        assert_eq!(
            interpolate("{count}: {name}", &values),
            "3: {count} & <photo>"
        );
        assert_eq!(
            interpolate("{unknown} {name}", &values),
            "{unknown} {count} & <photo>"
        );
        assert_eq!(
            translate(Language::Japanese, "user supplied content"),
            "user supplied content"
        );
    }

    #[test]
    fn catalogs_have_matching_keys_and_placeholders() {
        fn placeholders(value: &str) -> Vec<&str> {
            let mut result = Vec::new();
            let mut rest = value;
            while let Some(start) = rest.find('{') {
                let end = rest[start..].find('}').expect("closed placeholder") + start;
                result.push(&rest[start + 1..end]);
                rest = &rest[end + 1..];
            }
            result.sort_unstable();
            result
        }
        let reference = catalog(Language::German).unwrap();
        for language in [Language::German, Language::Japanese, Language::Spanish] {
            let catalog = catalog(language).unwrap();
            assert_eq!(catalog.len(), reference.len());
            for key in reference.keys() {
                let value = catalog.get(key).unwrap_or_else(|| panic!("missing {key}"));
                assert!(!value.trim().is_empty(), "empty {key}");
                assert_eq!(
                    placeholders(key),
                    placeholders(value),
                    "{language:?}: {key}"
                );
            }
            assert_ne!(translate(language, "Your library"), "Your library");
        }
    }

    /// Reads a Rust string literal starting at its opening quote; handles the
    /// escapes used in UI text and `\` line continuations.
    fn literal(source: &str) -> Option<String> {
        let mut chars = source.strip_prefix('"')?.chars().peekable();
        let mut value = String::new();
        while let Some(c) = chars.next() {
            match c {
                '"' => return Some(value),
                '\\' => match chars.next()? {
                    'n' => value.push('\n'),
                    't' => value.push('\t'),
                    '\n' | '\r' => while chars.next_if(|c| c.is_whitespace()).is_some() {},
                    'u' => {
                        let code: String =
                            chars.by_ref().skip(1).take_while(|c| *c != '}').collect();
                        value.push(char::from_u32(u32::from_str_radix(&code, 16).ok()?)?);
                    }
                    other => value.push(other),
                },
                c => value.push(c),
            }
        }
        None
    }

    /// The first string literal argument of every `name(` call, optionally
    /// after a `StatusCode::X,` argument.
    fn call_literals(source: &str, names: &[&str]) -> Vec<String> {
        let source = source
            .find("#[cfg(test)]")
            .map_or(source, |end| &source[..end]);
        let mut found = Vec::new();
        for name in names {
            let call = format!("{name}(");
            for (start, _) in source.match_indices(&call) {
                let before = source[..start].chars().next_back();
                if before.is_some_and(|c| c.is_alphanumeric() || c == '_') {
                    continue;
                }
                let mut rest = source[start + call.len()..].trim_start();
                if let Some(status) = rest.find("StatusCode::")
                    && status < 20
                {
                    rest = rest[status..]
                        .split_once(',')
                        .map_or("", |(_, r)| r)
                        .trim_start();
                }
                if let Some(value) = literal(rest) {
                    found.push(value);
                }
            }
        }
        found
    }

    fn rust_files(dir: &std::path::Path, files: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                rust_files(&path, files);
            } else if path.extension().is_some_and(|e| e == "rs") {
                files.push(path);
            }
        }
    }

    fn assert_translated(origin: &str, keys: impl IntoIterator<Item = String>) {
        let catalog = catalog(Language::German).unwrap();
        let mut missing: Vec<String> = keys
            .into_iter()
            .filter(|key| !catalog.contains_key(key))
            .collect();
        missing.sort();
        missing.dedup();
        assert!(
            missing.is_empty(),
            "{origin}: add these to every locales/*.json catalog:\n{}",
            missing.join("\n")
        );
    }

    #[test]
    fn every_ui_string_is_in_the_catalogs() {
        let mut files = Vec::new();
        rust_files(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut files,
        );
        let mut keys = Vec::new();
        for file in files {
            keys.extend(call_literals(
                &std::fs::read_to_string(file).unwrap(),
                &["t", "tr", "text"],
            ));
        }
        assert!(
            keys.len() > 500,
            "the source scan found only {} strings",
            keys.len()
        );
        assert_translated("omoide-web", keys);
    }

    /// Server error details are shown in the UI (`ApiError::http` translates
    /// exact matches), so user-facing ones need catalog entries too.
    #[test]
    fn user_facing_server_messages_are_in_the_catalogs() {
        // Request-shape and developer errors a user of the UI does not see.
        const NOT_SHOWN: &[&str] = &[
            "There was an error parsing the body",
            "Method Not Allowed",
            "Not Found",
            "Missing boundary in multipart.",
            "Invalid multipart data.",
            "Invalid cursor format",
            "Cursor does not match the requested sort",
            "Invalid timeline cursor.",
            "Invalid cursor format. Use YYYY-MM-DD.",
            "Filter bounds must be finite and nonnegative",
            "Minimum filter bound exceeds maximum",
            "start_time must be less than end_time",
            "source_id and target_id must differ",
            "master_media_id is required.",
            "order_by must be 'relevance' or 'date'",
            "No face IDs provided",
            "No media IDs provided.",
            "No known processors were requested.",
            "Processor not found",
            "Tinge is not configured",
            "Tinge can only be launched from a local session",
            "CLIP switching is unavailable in compatibility mode.",
        ];
        let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let mut files = Vec::new();
        rust_files(&crates.join("omoide-server/src"), &mut files);
        let mut keys = Vec::new();
        for file in files {
            keys.extend(call_literals(
                &std::fs::read_to_string(file).unwrap(),
                &[
                    "ApiError::new",
                    "not_found",
                    "bad_request",
                    "forbidden",
                    "conflict",
                ],
            ));
        }
        assert!(
            keys.len() > 50,
            "the server scan found only {} messages",
            keys.len()
        );
        let clip_index =
            std::fs::read_to_string(crates.join("omoide-db/src/clip_index.rs")).unwrap();
        let start = clip_index.find("NO_ACTIVE_INDEX: &str = ").unwrap() + 24;
        keys.push(literal(&clip_index[start..]).unwrap());
        assert_translated(
            "omoide-server",
            keys.into_iter()
                .filter(|key| !NOT_SHOWN.contains(&key.as_str())),
        );
    }
}
