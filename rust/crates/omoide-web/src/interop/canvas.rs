use super::RendererEvent;
use crate::ui::Button;
use dioxus::prelude::*;
use std::{
    cell::RefCell,
    rc::Rc,
    sync::atomic::{AtomicUsize, Ordering},
};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Kind {
    Map,
    Graph,
}

#[derive(Default)]
struct Lifetime {
    handle: RefCell<Option<Handle>>,
    latest: RefCell<String>,
}

#[component]
pub(super) fn Canvas(
    kind: Kind,
    payload: String,
    label: String,
    onevent: EventHandler<RendererEvent>,
) -> Element {
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    let id = use_hook(|| format!("renderer-{}", NEXT.fetch_add(1, Ordering::Relaxed)));
    let state = use_hook(|| Rc::new(Lifetime::default()));
    let mut ready = use_signal(|| false);
    let mut attached = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let mut generation = use_signal(|| 0_u32);
    let mut mounted = use_signal(|| false);
    let mut starting = use_signal(|| false);

    let updates = state.clone();
    use_effect(use_reactive((&payload,), move |(payload,)| {
        *updates.latest.borrow_mut() = payload.clone();
        if attached()
            && let Some(handle) = updates.handle.borrow().as_ref()
        {
            handle.update(&payload);
        }
    }));
    let cleanup = state.clone();
    use_drop(move || {
        // Destroy JS observers/listeners before dropping the Rust closure.
        cleanup.handle.borrow_mut().take();
    });
    let init = state.clone();
    let host = id.clone();
    use_effect(move || {
        let _ = generation();
        if !mounted() || starting() {
            return;
        }
        starting.set(true);
        let initial = init.latest.borrow().clone();
        let result = Handle::create(&host, kind, &initial, move |event| {
            if event == RendererEvent::Ready {
                ready.set(true);
            }
            if let RendererEvent::Error { message } = &event {
                error.set(Some(message.clone()));
            }
            onevent.call(event);
        });
        match result {
            Ok(handle) => {
                // Props may have changed while the library was loading.
                handle.update(&init.latest.borrow());
                *init.handle.borrow_mut() = Some(handle);
                error.set(None);
                attached.set(true);
            }
            Err(message) => {
                error.set(Some(message.clone()));
                onevent.call(RendererEvent::Error { message });
            }
        }
    });
    rsx! {
        div { class: "interop-frame",
            div { id, class: "interop-host", role: "region", aria_label: label,
                onmounted: move |_| mounted.set(true) }
            if let Some(message) = error() {
                div { class: "interop-status", role: "alert",
                    p { {crate::i18n::tr("Unable to display this view: {0}", &[("0", message.to_string())])} }
                    Button { onclick: move |_| {
                        state.handle.borrow_mut().take();
                        ready.set(false); attached.set(false); error.set(None); starting.set(false);
                        generation += 1;
                    }, {crate::i18n::t("Retry renderer")} }
                }
            } else if !ready() {
                div { class: "interop-status", role: "status", {crate::i18n::t("Loading view…")} }
            }
        }
    }
}

#[cfg(target_arch = "wasm32")]
mod browser {
    use super::*;
    use wasm_bindgen::{JsCast, prelude::*};

    #[wasm_bindgen(module = "/src/interop/bridge.js")]
    extern "C" {
        #[wasm_bindgen(catch, js_name = createRenderer)]
        fn create_renderer(
            id: &str,
            kind: &str,
            url: &str,
            css: &str,
            payload: &str,
            callback: &js_sys::Function,
        ) -> Result<JsValue, JsValue>;
        #[wasm_bindgen(js_name = updateRenderer)]
        fn update_renderer(handle: &JsValue, payload: &str);
        #[wasm_bindgen(js_name = destroyRenderer)]
        fn destroy_renderer(handle: &JsValue);
    }

    pub(super) struct Handle {
        value: JsValue,
        _callback: Closure<dyn FnMut(String)>,
    }
    impl Handle {
        pub fn create(
            id: &str,
            kind: Kind,
            payload: &str,
            mut on_event: impl FnMut(RendererEvent) + 'static,
        ) -> Result<Self, String> {
            let callback = Closure::new(move |text: String| {
                if let Ok(event) = serde_json::from_str(&text) {
                    on_event(event);
                }
            });
            let (kind, url, css) = match kind {
                Kind::Map => (
                    "map",
                    format!("{}/leaflet.js", asset!("/assets/vendor/leaflet")),
                    format!("{}/leaflet.css", asset!("/assets/vendor/leaflet")),
                ),
                Kind::Graph => (
                    "graph",
                    asset!("/assets/vendor/g6/g6.min.js").to_string(),
                    String::new(),
                ),
            };
            let value = create_renderer(
                id,
                kind,
                &url,
                &css,
                payload,
                callback.as_ref().unchecked_ref(),
            )
            .map_err(|e| {
                e.as_string()
                    .or_else(|| {
                        js_sys::Reflect::get(&e, &"message".into())
                            .ok()
                            .and_then(|v| v.as_string())
                    })
                    .unwrap_or_else(|| crate::i18n::text("Renderer initialization failed").into())
            })?;
            Ok(Self {
                value,
                _callback: callback,
            })
        }
        pub fn update(&self, payload: &str) {
            update_renderer(&self.value, payload);
        }
    }
    impl Drop for Handle {
        fn drop(&mut self) {
            destroy_renderer(&self.value);
        }
    }
}
#[cfg(target_arch = "wasm32")]
use browser::Handle;

#[cfg(not(target_arch = "wasm32"))]
struct Handle;
#[cfg(not(target_arch = "wasm32"))]
impl Handle {
    fn create(
        _: &str,
        _: Kind,
        _: &str,
        _: impl FnMut(RendererEvent) + 'static,
    ) -> Result<Self, String> {
        Err(crate::i18n::text("The map and graph require a web browser.").into())
    }
    fn update(&self, _: &str) {}
}
