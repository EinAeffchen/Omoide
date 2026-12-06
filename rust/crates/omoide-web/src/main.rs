//! Dioxus web frontend (PLAN.md §9). Built with `dx bundle --platform web`.
//!
//! Skeleton from task P1-1; pages are ported in phase 5. Runtime flags come
//! from `window.runtimeConfig`, injected into index.html by the backend (§8.4).

use dioxus::prelude::*;

fn main() {
    dioxus::launch(App);
}

/// Reads one string value of `window.runtimeConfig`.
fn runtime_config(key: &str) -> Option<String> {
    let window = web_sys::window()?;
    let config = js_sys_get(&window, "runtimeConfig")?;
    js_sys_get(&config, key)?.as_string()
}

fn js_sys_get(target: &wasm_bindgen::JsValue, key: &str) -> Option<wasm_bindgen::JsValue> {
    let value =
        web_sys::js_sys::Reflect::get(target, &wasm_bindgen::JsValue::from_str(key)).ok()?;
    (!value.is_undefined() && !value.is_null()).then_some(value)
}

#[component]
fn App() -> Element {
    let version = runtime_config("APP_VERSION").unwrap_or_else(|| "dev".to_owned());
    rsx! {
        main {
            h1 { "Omoide" }
            p { "Rust/Dioxus frontend skeleton, version {version}" }
        }
    }
}
