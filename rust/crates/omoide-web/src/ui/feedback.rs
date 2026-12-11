use super::{IconButton, IconKind, Tone, use_ui_id};
use dioxus::prelude::*;

/// A square thumbnail that keeps its size when loading fails and offers a
/// reload (U1). Regenerating a missing preview is the backend's job (U2).
#[component]
pub fn Thumbnail(
    src: String,
    alt: String,
    #[props(default)] class: String,
    #[props(default = "lazy".into())] loading: String,
) -> Element {
    let mut failed = use_signal(|| false);
    let mut attempt = use_signal(|| 0_u32);
    let url = if attempt() == 0 {
        src.clone()
    } else {
        format!(
            "{src}{}retry={}",
            if src.contains('?') { '&' } else { '?' },
            attempt()
        )
    };
    rsx! {span{class:"thumb-frame {class}",
        if failed(){span{class:"thumb-failed",role:"img",aria_label:"Preview unavailable for {alt}",
            super::Icon{kind:super::IconKind::ImageOff}
            span{"Preview unavailable"}
            button{r#type:"button",onclick:move |e:MouseEvent|{e.prevent_default();e.stop_propagation();failed.set(false);attempt+=1;},"Retry"}
        }}else{img{src:url,alt:alt.clone(),loading,onerror:move |_|failed.set(true)}}
    }}
}
#[component]
pub fn Card(title: String, children: Element) -> Element {
    rsx! { section { class: "ui-card", h2 { "{title}" } {children} } }
}

#[component]
pub fn Badge(label: String, count: usize, children: Element) -> Element {
    rsx! { span { class: "ui-badge-wrap", {children}
        if count > 0 { span { class: "ui-badge", aria_label: "{label}: {count}",
            if count > 99 { "99+" } else { "{count}" }
        } }
    } }
}

/// For a passive help label. IconButton supplies its own accessible label/title.
#[component]
pub fn Tooltip(text: String, children: Element) -> Element {
    let id = use_ui_id("tooltip");
    let mut dismissed = use_signal(|| false);
    rsx! { span { class: "ui-tooltip-wrap", tabindex: "0", aria_describedby: id.clone(),
        onkeydown: move |event: KeyboardEvent| { if event.key() == Key::Escape { dismissed.set(true); } },
        onblur: move |_| dismissed.set(false), onmouseleave: move |_| dismissed.set(false),
        {children}
        span { id, role: "tooltip", class: "ui-tooltip", style: dismissed().then_some("display:none"), "{text}" }
    } }
}

#[component]
pub fn Skeleton(
    #[props(default = "100%".into())] width: String,
    #[props(default = "120px".into())] height: String,
) -> Element {
    rsx! { div { class: "ui-skeleton", aria_hidden: "true", style: "width:{width};height:{height}" } }
}

#[component]
pub fn LinearProgress(label: String, #[props(default)] value: Option<f64>) -> Element {
    let value = value.map(clamp_progress);
    rsx! { div { class: "ui-progress", role: "progressbar", aria_label: label,
        aria_valuemin: "0", aria_valuemax: "100", aria_valuenow: value.map(|v| v.to_string()),
        span { class: if value.is_some() { "ui-progress-bar" } else { "ui-progress-bar indeterminate" },
            style: value.map(|v| format!("width:{v}%")) }
    } }
}

fn clamp_progress(value: f64) -> f64 {
    if value.is_finite() {
        value.clamp(0.0, 100.0)
    } else {
        0.0
    }
}

#[component]
pub fn Snackbar(
    message: String,
    #[props(default)] tone: Tone,
    onclose: EventHandler<()>,
    #[props(default)] action: Option<Element>,
) -> Element {
    rsx! { div { class: "ui-snackbar {tone.class()}", role: if tone == Tone::Error { "alert" } else { "status" },
        span { "{message}" }
        {action}
        IconButton { label: "Dismiss notification", icon: IconKind::Close, onclick: move |_| onclose.call(()) }
    } }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ToastMessage {
    id: usize,
    tone: Tone,
    message: String,
}

#[derive(Clone, Copy)]
pub struct ToastQueue {
    messages: Signal<Vec<ToastMessage>>,
    next_id: Signal<usize>,
}
impl ToastQueue {
    /// Messages stay until dismissed so assistive-technology users can read
    /// them. Callers decide when a notification is relevant.
    pub fn push(mut self, tone: Tone, message: impl Into<String>) {
        let id = (self.next_id)();
        self.next_id.set(id + 1);
        self.messages.write().push(ToastMessage {
            id,
            tone,
            message: message.into(),
        });
    }
    fn dismiss(mut self, id: usize) {
        self.messages.write().retain(|message| message.id != id);
    }
}

pub fn use_toasts() -> ToastQueue {
    use_context::<ToastQueue>()
}

#[component]
pub fn ToastProvider(children: Element) -> Element {
    let queue = use_context_provider(|| ToastQueue {
        messages: Signal::new(Vec::new()),
        next_id: Signal::new(1),
    });
    rsx! {
        {children}
        div { class: "ui-toast-viewport", aria_label: "Notifications",
            for message in (queue.messages)() {
                Snackbar { key: "{message.id}", message: message.message, tone: message.tone,
                    onclose: move |_| queue.dismiss(message.id) }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn progress_never_emits_nonfinite_or_out_of_range_aria_values() {
        assert_eq!(clamp_progress(-10.0), 0.0);
        assert_eq!(clamp_progress(105.0), 100.0);
        assert_eq!(clamp_progress(42.5), 42.5);
        assert_eq!(clamp_progress(f64::NAN), 0.0);
        assert_eq!(clamp_progress(f64::INFINITY), 0.0);
    }
}
