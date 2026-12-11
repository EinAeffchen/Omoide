//! Shared UI kit. Controlled form state belongs to the caller; no component
//! writes application settings. Preview recovery performs explicit API reads/writes.
mod controls;
pub mod demo;
mod directory;
mod feedback;
mod infinite;
mod overlays;

pub use controls::*;
pub use directory::DirectoryPickerButton;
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

/// Match the reference app's binary byte scale and B/KB/MB/GB/TB labels.
pub fn format_bytes(size: i64) -> String {
    let size = size.max(0) as f64;
    if size < 1024. {
        return format!("{} B", size as i64);
    }
    let units = ["KB", "MB", "GB", "TB"];
    let mut value = size / 1024.;
    let mut index = 0;
    while value >= 1024. && index + 1 < units.len() {
        value /= 1024.;
        index += 1;
    }
    format!("{value:.1} {}", units[index])
}
