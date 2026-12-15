use serde_json::Value;

/// Flags use the React defaults and the existing server-injected key names.
#[derive(Clone, Debug, PartialEq)]
pub struct RuntimeConfig {
    pub presentation_mode: bool,
    pub enable_people: bool,
    pub meme_mode: bool,
    pub events_enabled: bool,
    pub video_convert_on_the_fly: bool,
    pub person_relationship_max_nodes: f64,
    pub app_version: String,
}

impl RuntimeConfig {
    pub fn from_value(value: &Value) -> Result<Self, String> {
        if !value.is_object() {
            return Err(crate::i18n::text(
                "The backend did not supply a runtime configuration object.",
            )
            .into());
        }
        let string = |key: &str| value.get(key).and_then(Value::as_str);
        let flag = |key: &str| string(key).is_some_and(|s| s.eq_ignore_ascii_case("true"));
        let enabled = |key: &str| !string(key).is_some_and(|s| s.eq_ignore_ascii_case("false"));
        Ok(Self {
            presentation_mode: flag("VITE_API_PRESENTATION_MODE"),
            enable_people: flag("VITE_API_ENABLE_PEOPLE"),
            meme_mode: flag("VITE_API_MEME_MODE"),
            events_enabled: enabled("VITE_API_EVENTS_ENABLED"),
            video_convert_on_the_fly: flag("VIDEO_CONVERT_ON_THE_FLY"),
            person_relationship_max_nodes: string("PERSON_RELATIONSHIP_MAX_NODES")
                .and_then(|s| s.parse::<f64>().ok())
                .filter(|n| n.is_finite() && *n > 0.0)
                .unwrap_or(100.0),
            app_version: string("APP_VERSION").unwrap_or("dev").to_owned(),
        })
    }

    /// Parse only the injected JSON, never execute returned HTML or JavaScript.
    pub fn from_html(html: &str) -> Result<Self, String> {
        let json = html
            .split_once("<script>window.runtimeConfig = ")
            .and_then(|(_, tail)| tail.split_once(";</script>"))
            .map(|(json, _)| json)
            .ok_or(crate::i18n::text(
                "The backend page has no runtime configuration. Check the backend's static_dir.",
            ))?;
        let value = serde_json::from_str(json).map_err(|e| {
            crate::i18n::tr(
                "Invalid runtime configuration: {0}",
                &[("0", format!("{:}", e))],
            )
        })?;
        Self::from_value(&value)
    }

    #[cfg(target_arch = "wasm32")]
    pub async fn load() -> Result<Self, String> {
        use wasm_bindgen::JsValue;
        let window = web_sys::window().ok_or(crate::i18n::text("A browser window is required."))?;
        let value = web_sys::js_sys::Reflect::get(&window, &JsValue::from_str("runtimeConfig"))
            .map_err(|_| crate::i18n::text("Cannot read runtime configuration."))?;
        if !value.is_undefined() && !value.is_null() {
            let json = web_sys::js_sys::JSON::stringify(&value)
                .map_err(|_| crate::i18n::text("Cannot serialize runtime configuration."))?
                .as_string()
                .ok_or(crate::i18n::text("Invalid runtime configuration."))?;
            return Self::from_value(&serde_json::from_str(&json).map_err(|e| e.to_string())?);
        }
        let response = gloo_net::http::Request::get("/__omoide_runtime/")
            .send()
            .await
            .map_err(|e| {
                crate::i18n::tr("Cannot reach the backend: {0}", &[("0", format!("{:}", e))])
            })?;
        if !response.ok() {
            return Err(crate::i18n::tr(
                "Cannot load backend configuration (HTTP {0}).",
                &[("0", format!("{:}", response.status()))],
            ));
        }
        Self::from_html(&response.text().await.map_err(|e| e.to_string())?)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub async fn load() -> Result<Self, String> {
        Err("Run omoide-web in a browser with dx serve --platform web.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn react_defaults_and_server_keys() {
        let defaults = RuntimeConfig::from_value(&json!({})).unwrap();
        assert!(!defaults.presentation_mode && !defaults.enable_people && !defaults.meme_mode);
        assert!(defaults.events_enabled);
        assert!(!defaults.video_convert_on_the_fly);
        assert_eq!(defaults.person_relationship_max_nodes, 100.0);
        let flags = RuntimeConfig::from_value(&json!({
            "VITE_API_PRESENTATION_MODE": "TRUE", "VITE_API_ENABLE_PEOPLE": "true",
            "VITE_API_MEME_MODE": "true", "VITE_API_EVENTS_ENABLED": "False",
            "VIDEO_CONVERT_ON_THE_FLY": "true", "PERSON_RELATIONSHIP_MAX_NODES": "25",
            "APP_VERSION": "0.7.7"
        }))
        .unwrap();
        assert!(flags.presentation_mode && flags.enable_people && flags.meme_mode);
        assert!(!flags.events_enabled);
        assert!(flags.video_convert_on_the_fly);
        assert_eq!(flags.person_relationship_max_nodes, 25.0);
        assert_eq!(flags.app_version, "0.7.7");
        for value in ["0", "-1", "NaN", "inf", "bad"] {
            assert_eq!(
                RuntimeConfig::from_value(&json!({"PERSON_RELATIONSHIP_MAX_NODES": value}))
                    .unwrap()
                    .person_relationship_max_nodes,
                100.0
            );
        }
    }

    #[test]
    fn dev_config_only_parses_the_injected_json() {
        let html = r#"<html><head><script>window.runtimeConfig = {"APP_VERSION": "思い出", "VITE_API_PRESENTATION_MODE": "true"};</script></head><body></body></html>"#;
        let config = RuntimeConfig::from_html(html).unwrap();
        assert_eq!(config.app_version, "思い出");
        assert!(config.presentation_mode);
        assert!(RuntimeConfig::from_html("<html></html>").is_err());
        assert!(
            RuntimeConfig::from_html("<script>window.runtimeConfig = alert(1);</script>").is_err()
        );
        assert!(RuntimeConfig::from_value(&Value::Null).is_err());
    }
}
