//! Bound rich-card DOM work for long lists while retaining all loaded records
//! and navigation IDs. Small grids and the accessible full-list option are plain.
use super::MediaCard;
use dioxus::prelude::*;
use omoide_types::MediaPreview;
use std::{
    cell::RefCell,
    rc::Rc,
    sync::atomic::{AtomicUsize, Ordering},
};

#[derive(Clone, Copy, Default, PartialEq)]
struct Bounds {
    start: usize,
    end: usize,
    top: f64,
    bottom: f64,
}

#[component]
pub fn WindowedMediaGrid(
    #[props(into)] items: Rc<Vec<MediaPreview>>,
    list_key: String,
    ids: Rc<Vec<i64>>,
    restore_scroll: f64,
) -> Element {
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    let id = use_hook(|| format!("media-window-{}", NEXT.fetch_add(1, Ordering::Relaxed)));
    let mut bounds = use_signal(Bounds::default);
    let mut mounted = use_signal(|| false);
    let lifetime = use_hook(|| Rc::new(RefCell::new(None::<Handle>)));
    let cleanup = lifetime.clone();
    use_drop(move || {
        cleanup.borrow_mut().take();
    });
    let updates = lifetime.clone();
    let host = id.clone();
    let count = items.len();
    use_effect(use_reactive((&count,), move |(count,)| {
        if !mounted() {
            return;
        }
        if let Some(handle) = updates.borrow().as_ref() {
            handle.update(count);
            return;
        }
        let handle = Handle::create(&host, count, restore_scroll, move |value| {
            if *bounds.peek() != value {
                bounds.set(value);
            }
        });
        *updates.borrow_mut() = Some(handle);
    }));
    let value = bounds();
    let end = if value.end == 0 {
        count.min(60)
    } else {
        value.end.min(count)
    };
    let start = value.start.min(end);
    // Scroll anchoring would chase the cards this window swaps out and
    // scroll on its own after a column change, so the spacers own position.
    rsx! {div{id,style:"overflow-anchor:none",onmounted:move |_|mounted.set(true),"data-loaded-count":"{count}",
        div{style:"height:{value.top}px",aria_hidden:"true"}
        div{class:"media-grid",aria_label:crate::i18n::tr("Media gallery, items {0} through {1} of {2}", &[("0", format!("{:}", start+1)), ("1", format!("{:}", end)), ("2", format!("{:}", count))]),
            for item in &items[start..end]{MediaCard{key:"{item.id}",media:item.clone(),list_key:list_key.clone(),navigation_ids:ids.clone()}}
        }
        div{style:"height:{value.bottom}px",aria_hidden:"true"}
    }}
}

#[cfg(target_arch = "wasm32")]
mod browser {
    use super::*;
    use wasm_bindgen::{JsCast, prelude::*};
    #[wasm_bindgen(module = "/src/library/window.js")]
    extern "C" {
        #[wasm_bindgen(js_name = createGridWindow)]
        fn create(id: &str, count: usize, restore: f64, callback: &js_sys::Function) -> JsValue;
        #[wasm_bindgen(js_name = updateGridWindow)]
        fn update(handle: &JsValue, count: usize);
        #[wasm_bindgen(js_name = destroyGridWindow)]
        fn destroy(handle: &JsValue);
    }
    pub(super) struct Handle {
        value: JsValue,
        _callback: Closure<dyn FnMut(usize, usize, f64, f64)>,
    }
    impl Handle {
        pub fn create(
            id: &str,
            count: usize,
            restore: f64,
            mut callback: impl FnMut(Bounds) + 'static,
        ) -> Self {
            let callback = Closure::new(move |start, end, top, bottom| {
                callback(Bounds {
                    start,
                    end,
                    top,
                    bottom,
                })
            });
            let value = create(id, count, restore, callback.as_ref().unchecked_ref());
            Self {
                value,
                _callback: callback,
            }
        }
        pub fn update(&self, count: usize) {
            update(&self.value, count);
        }
    }
    impl Drop for Handle {
        fn drop(&mut self) {
            destroy(&self.value);
        }
    }
}
#[cfg(target_arch = "wasm32")]
use browser::Handle;
#[cfg(not(target_arch = "wasm32"))]
struct Handle;
#[cfg(not(target_arch = "wasm32"))]
impl Handle {
    fn create(_: &str, _: usize, _: f64, _: impl FnMut(Bounds) + 'static) -> Self {
        Self
    }
    fn update(&self, _: usize) {}
}
