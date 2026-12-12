use super::{Button, ButtonVariant};
use crate::api::{ApiClient, Query};
use dioxus::prelude::*;

fn desktop_available() -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        web_sys::window()
            .and_then(|window| {
                js_sys::Reflect::get(
                    &window,
                    &wasm_bindgen::JsValue::from_str("__OMOIDE_DESKTOP__"),
                )
                .ok()
            })
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        false
    }
}

/// Native selection supplements editable paths; cancelling keeps the old value.
#[component]
pub fn DirectoryPickerButton(
    onselect: EventHandler<String>,
    #[props(default)] disabled: bool,
) -> Element {
    let api = use_context::<ApiClient>();
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    if !desktop_available() {
        return rsx! {};
    }
    rsx! {
        Button { variant: ButtonVariant::Secondary, disabled: disabled || busy(), onclick: move |_| {
            if busy() { return; }
            busy.set(true);
            error.set(None);
            spawn(async move {
                let result = api.get::<serde_json::Value>("/api/config/pick-directory", Query::default(), None).await;
                busy.set(false);
                match result {
                    Ok(value) => if let Some(path) = value["path"].as_str().filter(|s| !s.is_empty()) { onselect.call(path.to_owned()); },
                    Err(e) => error.set(Some(e.message)),
                }
            });
        }, if busy() { {crate::i18n::t("Choosing folder…")} } else { {crate::i18n::t("Browse…")} } }
        if let Some(error) = error() { p { role: "alert", "{error}" } }
    }
}
