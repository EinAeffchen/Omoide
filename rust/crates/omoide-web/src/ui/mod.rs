//! Shared UI kit. Controlled form state belongs to the caller; no component
//! writes application settings or makes an API request.
mod controls;
pub mod demo;
mod feedback;
mod infinite;
mod overlays;

pub use controls::*;
pub use feedback::*;
pub use infinite::*;
pub use overlays::*;

use dioxus::prelude::*;
use std::sync::atomic::{AtomicUsize, Ordering};

fn use_ui_id(prefix: &str) -> String {
    static NEXT_ID: AtomicUsize = AtomicUsize::new(1);
    let id = use_hook(|| NEXT_ID.fetch_add(1, Ordering::Relaxed));
    format!("ui-{prefix}-{id}")
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tone {
    #[default]
    Neutral,
    Success,
    Warning,
    Error,
}
impl Tone {
    pub fn class(self) -> &'static str {
        match self {
            Self::Neutral => "neutral",
            Self::Success => "success",
            Self::Warning => "warning",
            Self::Error => "error",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub value: String,
    pub label: String,
    pub disabled: bool,
}
impl Choice {
    pub fn new(value: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            value: value.into(),
            label: label.into(),
            disabled: false,
        }
    }
}

#[cfg(target_arch = "wasm32")]
fn focus_id(id: &str) {
    use wasm_bindgen::JsCast;
    if let Some(element) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.get_element_by_id(id))
        .and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok())
    {
        let _ = element.focus();
    }
}
#[cfg(not(target_arch = "wasm32"))]
fn focus_id(_: &str) {}
