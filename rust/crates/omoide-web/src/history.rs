//! Browser URLs with back/forward bounded to this app session. The default
//! WebHistory reports both directions as available, including the native
//! launcher's loading document before the app's first page.
use dioxus::history::History;
use dioxus::prelude::*;
use std::{
    any::Any,
    cell::{Cell, RefCell},
    collections::{HashMap, VecDeque},
    rc::Rc,
    sync::Arc,
};
use wasm_bindgen::{JsCast, closure::Closure};

pub struct AppHistory {
    inner: dioxus::web::WebHistory,
    end: Cell<u32>,
}
impl Default for AppHistory {
    fn default() -> Self {
        let this = Self {
            inner: dioxus::web::WebHistory::new(Some(String::new()), false),
            end: Cell::new(0),
        };
        this.write(&this.current_route(), 0, false);
        this
    }
}
impl AppHistory {
    fn position(&self) -> u32 {
        web_sys::window()
            .and_then(|w| w.history().ok())
            .and_then(|h| h.state().ok())
            .and_then(|s| js_sys::Reflect::get(&s, &"omoidePosition".into()).ok())
            .and_then(|s| s.as_f64())
            .unwrap_or(0.0) as u32
    }
    fn write(&self, route: &str, position: u32, push: bool) -> bool {
        let Some(history) = web_sys::window().and_then(|w| w.history().ok()) else {
            return false;
        };
        let state = js_sys::Object::new();
        let _ = js_sys::Reflect::set(&state, &"omoidePosition".into(), &position.into());
        if push {
            history.push_state_with_url(&state, "", Some(route)).is_ok()
        } else {
            history
                .replace_state_with_url(&state, "", Some(route))
                .is_ok()
        }
    }
}
impl History for AppHistory {
    fn current_route(&self) -> String {
        self.inner.current_route()
    }
    fn can_go_back(&self) -> bool {
        self.position() > 0
    }
    fn can_go_forward(&self) -> bool {
        self.position() < self.end.get()
    }
    fn go_back(&self) {
        if self.can_go_back() {
            self.inner.go_back();
        }
    }
    fn go_forward(&self) {
        if self.can_go_forward() {
            self.inner.go_forward();
        }
    }
    fn push(&self, route: String) {
        if route != self.current_route() {
            let next = self.position() + 1;
            if self.write(&route, next, true) {
                self.end.set(next);
            }
        }
    }
    fn replace(&self, route: String) {
        self.write(&route, self.position(), false);
    }
    fn external(&self, url: String) -> bool {
        self.inner.external(url)
    }
    fn updater(&self, callback: Arc<dyn Fn() + Send + Sync>) {
        // Keep the listener alive for the lifetime of the application.
        let listener =
            Closure::wrap(Box::new(move |_: web_sys::Event| callback()) as Box<dyn FnMut(_)>);
        if let Some(window) = web_sys::window() {
            let _ = window
                .add_event_listener_with_callback("popstate", listener.as_ref().unchecked_ref());
            listener.forget();
        }
    }
}

pub fn browser_history() -> Rc<dyn History> {
    Rc::new(AppHistory::default())
}

type Fields = HashMap<&'static str, Box<dyn Any>>;

/// Small UI choices only. Never cache responses or confirmation dialogs here.
/// Keep a bounded set of recent routes in this app instance (one library).
#[derive(Clone, Default)]
pub(crate) struct ViewMemory(Rc<RefCell<VecDeque<(String, Fields)>>>);

impl ViewMemory {
    fn get<T: Clone + 'static>(&self, route: &str, key: &'static str) -> Option<T> {
        self.0
            .borrow()
            .iter()
            .find(|(r, _)| r == route)
            .and_then(|(_, fields)| fields.get(key)?.downcast_ref::<T>())
            .cloned()
    }

    fn save<T: 'static>(&self, route: String, key: &'static str, value: T) {
        let mut views = self.0.borrow_mut();
        let mut fields = views
            .iter()
            .position(|(r, _)| r == &route)
            .and_then(|i| views.remove(i))
            .map(|(_, v)| v)
            .unwrap_or_default();
        fields.insert(key, Box::new(value));
        views.push_front((route, fields));
        views.truncate(64);
    }
}

/// Restore only on mount. Key detail components by their id so navigation
/// between two people always saves to the original person's route.
pub(crate) fn use_view_signal<T: Clone + 'static>(
    key: &'static str,
    initial: impl FnOnce() -> T,
) -> Signal<T> {
    let memory = use_context::<ViewMemory>();
    let route = use_route::<crate::routes::Route>().to_string();
    let value = use_signal(|| memory.get(&route, key).unwrap_or_else(initial));
    use_drop(move || memory.save(route, key, value.peek().clone()));
    value
}

/// Capture transient values such as the viewport before the view disappears.
pub(crate) fn use_view_snapshot<T: Clone + 'static>(
    key: &'static str,
    capture: impl FnOnce() -> T + 'static,
) -> Signal<Option<T>> {
    let memory = use_context::<ViewMemory>();
    let route = use_route::<crate::routes::Route>().to_string();
    let saved = use_signal(|| memory.get(&route, key));
    use_drop(move || memory.save(route, key, capture()));
    saved
}
