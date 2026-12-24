//! One subscriber-driven task poller for the header and future page refreshes.
mod model;
mod panel;
pub use model::TaskSnapshot;
pub use panel::{TaskControls, TaskFailures};

use crate::api::ApiClient;
use dioxus::prelude::*;
use futures_util::{
    StreamExt,
    future::{Either, select},
};
use std::{cell::Cell, rc::Rc};

#[derive(Clone, Copy)]
enum Command {
    Subscribe,
    Unsubscribe,
    Refresh(Option<EventHandler<()>>),
    Visibility,
}

#[derive(Clone, Copy)]
pub struct TaskEvents {
    pub snapshot: Signal<TaskSnapshot>,
    channel: Coroutine<Command>,
}
impl TaskEvents {
    pub fn refresh(self) {
        self.channel.send(Command::Refresh(None));
    }
    fn refresh_then(self, done: EventHandler<()>) {
        self.channel.send(Command::Refresh(Some(done)));
    }
}

/// Subscriptions stop with their component. The header subscribes in writable
/// mode; a page may also subscribe and react to `snapshot.version(types)`.
pub fn use_task_events(enabled: bool) -> TaskEvents {
    let events = use_context::<TaskEvents>();
    let subscribed = use_hook(|| Rc::new(Cell::new(false)));
    let effect = subscribed.clone();
    use_effect(use_reactive((&enabled,), move |(enabled,)| {
        if effect.replace(enabled) != enabled {
            events.channel.send(if enabled {
                Command::Subscribe
            } else {
                Command::Unsubscribe
            });
        }
    }));
    use_drop(move || {
        if subscribed.get() {
            events.channel.send(Command::Unsubscribe);
        }
    });
    events
}

#[component]
pub fn TaskEventsProvider(children: Element) -> Element {
    let api = use_context::<ApiClient>();
    let mut snapshot = use_signal(TaskSnapshot::default);
    let channel = use_coroutine(move |mut messages: UnboundedReceiver<Command>| async move {
        let mut subscribers = 0_usize;
        let mut failures = 0_u32;
        loop {
            let command = if subscribers == 0 {
                messages.next().await
            } else {
                let next = messages.next();
                let timer = delay(model::poll_delay(failures));
                futures_util::pin_mut!(next, timer);
                match select(next, timer).await {
                    Either::Left((command, _)) => command,
                    Either::Right(_) => Some(Command::Visibility),
                }
            };
            let Some(command) = command else {
                break;
            };
            match command {
                Command::Subscribe => {
                    subscribers += 1;
                    if subscribers > 1 {
                        continue;
                    }
                }
                Command::Unsubscribe => {
                    subscribers = subscribers.saturating_sub(1);
                    continue;
                }
                Command::Visibility if subscribers == 0 => continue,
                _ => {}
            }
            if !matches!(command, Command::Refresh(_)) && !visible() {
                continue;
            }
            let abort = crate::api::RequestAbort::new();
            let result = futures_util::try_join!(
                api.active_tasks(abort.signal()),
                api.completed_tasks(abort.signal())
            );
            let now = now_ms();
            match result {
                Ok((active, completed)) => {
                    failures = 0;
                    snapshot.write().apply(active, completed, now);
                }
                Err(error) => {
                    failures = failures.saturating_add(1);
                    let mut data = snapshot.write();
                    data.error = Some(error.message);
                    data.now_ms = now;
                }
            }
            if let Command::Refresh(Some(done)) = command {
                done.call(());
            }
        }
    });
    use_context_provider(|| TaskEvents { snapshot, channel });
    let _visibility = use_hook(move || {
        Rc::new(VisibilityListener::new(move || {
            channel.send(Command::Visibility)
        }))
    });
    rsx! {{children}}
}

#[cfg(target_arch = "wasm32")]
async fn delay(ms: u32) {
    gloo_timers::future::TimeoutFuture::new(ms).await;
}
#[cfg(not(target_arch = "wasm32"))]
async fn delay(_: u32) {
    futures_util::future::pending::<()>().await;
}
#[cfg(target_arch = "wasm32")]
fn visible() -> bool {
    web_sys::window()
        .and_then(|w| w.document())
        .is_some_and(|d| !d.hidden())
}
#[cfg(not(target_arch = "wasm32"))]
fn visible() -> bool {
    false
}
#[cfg(target_arch = "wasm32")]
fn now_ms() -> f64 {
    js_sys::Date::now()
}
#[cfg(not(target_arch = "wasm32"))]
fn now_ms() -> f64 {
    0.0
}

#[cfg(target_arch = "wasm32")]
struct VisibilityListener {
    document: Option<web_sys::Document>,
    callback: wasm_bindgen::closure::Closure<dyn FnMut()>,
}
#[cfg(target_arch = "wasm32")]
impl VisibilityListener {
    fn new(callback: impl FnMut() + 'static) -> Self {
        use wasm_bindgen::JsCast;
        let callback = wasm_bindgen::closure::Closure::new(callback);
        let document = web_sys::window().and_then(|w| w.document());
        if let Some(doc) = &document {
            let _ = doc.add_event_listener_with_callback(
                "visibilitychange",
                callback.as_ref().unchecked_ref(),
            );
        }
        Self { document, callback }
    }
}
#[cfg(target_arch = "wasm32")]
impl Drop for VisibilityListener {
    fn drop(&mut self) {
        use wasm_bindgen::JsCast;
        if let Some(doc) = &self.document {
            let _ = doc.remove_event_listener_with_callback(
                "visibilitychange",
                self.callback.as_ref().unchecked_ref(),
            );
        }
    }
}
#[cfg(not(target_arch = "wasm32"))]
struct VisibilityListener;
#[cfg(not(target_arch = "wasm32"))]
impl VisibilityListener {
    fn new(_: impl FnMut() + 'static) -> Self {
        Self
    }
}
