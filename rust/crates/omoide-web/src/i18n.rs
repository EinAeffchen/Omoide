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
        label { class: "language-selector",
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
}
