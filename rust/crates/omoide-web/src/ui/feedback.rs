use super::{IconButton, IconKind, Tone, use_ui_id};
use dioxus::prelude::*;

/// Only mounted after an image fails, so healthy grids do not stat each file.
#[component]
pub fn PreviewRecovery(media_id: i64, onready: EventHandler<String>) -> Element {
    use crate::api::{ApiClient, Method, Query};
    use omoide_types::{PreviewState, PreviewStatus};
    let api = use_context::<ApiClient>();
    let config = use_context::<crate::config::RuntimeConfig>();
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let mut status = use_resource(move || async move {
        api.get::<PreviewStatus>(
            &format!("/api/media/{media_id}/preview"),
            Query::default(),
            None,
        )
        .await
    });
    let value = status().and_then(Result::ok);
    let label = match value.as_ref().map(|v| v.state) {
        Some(PreviewState::OriginalMissing) => crate::i18n::text("Original file missing"),
        Some(PreviewState::PreviewFailed) => crate::i18n::text("Preview generation failed"),
        Some(PreviewState::PreviewMissing) => crate::i18n::text("Preview missing"),
        _ => crate::i18n::text("Preview unavailable"),
    };
    let missing = value.as_ref().is_some_and(|v| !v.original_exists);
    rsx! {span{class:"preview-recovery",
        span{"{label}"}
        if let Some(message)=error(){span{role:"alert","{message}"}}
        if let Some(Err(e))=status(){span{role:"alert","{e}"}}
        if !config.presentation_mode && !missing {
            button{r#type:"button",disabled:busy(),onclick:move |event:MouseEvent|{
                event.prevent_default(); event.stop_propagation();
                if *busy.peek(){return;}
                busy.set(true);error.set(None);
                spawn(async move {
                    let result=api.request(Method::Post,&format!("/api/media/{media_id}/preview")).read::<PreviewStatus>().await;
                    match result {
                        Ok(value) if value.state == PreviewState::Ready => {
                            if let Some(path)=value.thumbnail_path {onready.call(crate::interop::thumbnail_url(&path));}
                        }
                        Ok(value) => {error.set(value.error.or(Some(crate::i18n::text("The preview could not be generated.").into())));status.restart();}
                        Err(e) => error.set(Some(e.message)),
                    }
                    busy.set(false);
                });
            },if busy(){{crate::i18n::t("Generating preview…")}}else{{crate::i18n::t("Retry")}}}
        }
    }}
}

/// A square thumbnail that keeps its size when loading fails and offers a
/// reload (U1). Regenerating a missing preview is the backend's job (U2).
#[component]
pub fn Thumbnail(
    src: String,
    alt: String,
    #[props(default)] class: String,
    #[props(default = "lazy".into())] loading: String,
    #[props(default)] media_id: Option<i64>,
) -> Element {
    let mut failed = use_signal(|| false);
    let mut attempt = use_signal(|| 0_u32);
    let mut recovered = use_signal(|| None::<String>);
    let src = recovered().unwrap_or(src);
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
        if failed(){span{class:"thumb-failed",role:"img",aria_label:crate::i18n::tr("Preview unavailable for {0}", &[("0", alt.to_string())]),
            super::Icon{kind:super::IconKind::ImageOff}
            if let Some(id)=media_id {PreviewRecovery{media_id:id,onready:move |url|{recovered.set(Some(url));failed.set(false);attempt+=1;}}}
            else {span{{crate::i18n::t("Preview unavailable")}}button{r#type:"button",onclick:move |e:MouseEvent|{e.prevent_default();e.stop_propagation();failed.set(false);attempt+=1;},{crate::i18n::t("Retry")}}}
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
    let mut hovered = use_signal(|| false);
    let mut focused = use_signal(|| false);
    // Never time out errors, warnings or an action the user might need.
    // A keyed snackbar owns its timer, so unmounting cancels it.
    #[cfg(target_arch = "wasm32")]
    {
        let timed = action.is_none() && matches!(tone, Tone::Success | Tone::Neutral);
        use_resource(use_reactive((&message, &timed), move |(_, timed)| {
            let paused = hovered() || focused();
            async move {
                if timed && !paused {
                    gloo_timers::future::TimeoutFuture::new(4000).await;
                    onclose.call(());
                }
            }
        }));
    }
    rsx! { div { class: "ui-snackbar {tone.class()}", role: if tone == Tone::Error { "alert" } else { "status" },
        onmouseenter:move |_|hovered.set(true),onmouseleave:move |_|hovered.set(false),
        onfocusin:move |_|focused.set(true),onfocusout:move |_|focused.set(false),
        span { "{message}" }
        {action}
        IconButton { label: crate::i18n::t("Dismiss notification"), icon: IconKind::Close, onclick: move |_| onclose.call(()) }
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
        div { class: "ui-toast-viewport", aria_label: crate::i18n::t("Notifications"),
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
