use super::{Button, ButtonVariant};
use dioxus::prelude::*;

/// Cursor ownership and fetching stay with the caller. A keyed visibility
/// sentinel observes each newly appended page through Dioxus's built-in
/// IntersectionObserver, with one request per cursor key (or item count) and a
/// manual fallback. Include a reset generation in cursor_key when restarting.
#[component]
pub fn InfiniteList(
    item_count: usize,
    has_more: bool,
    loading: bool,
    onloadmore: EventHandler<()>,
    children: Element,
    #[props(default)] error: Option<String>,
    #[props(default = true)] automatic: bool,
    #[props(default)] cursor_key: Option<String>,
) -> Element {
    let mut requested = use_signal(|| None::<String>);
    let request_key = cursor_key.unwrap_or_else(|| item_count.to_string());
    let retry_key = request_key.clone();
    let can_load = has_more && !loading && error.is_none();
    let sentinel_key = request_key.clone();
    let request = use_callback(move |_| {
        if can_load && requested().as_ref() != Some(&request_key) {
            requested.set(Some(request_key.clone()));
            onloadmore.call(());
        }
    });
    rsx! { div { class: "ui-infinite-list", aria_busy: loading.to_string(),
        {children}
        if let Some(error) = error {
            div { class: "ui-list-status", role: "alert",
                p { "{error}" }
                Button { variant: ButtonVariant::Secondary, disabled: loading,
                    onclick: move |_| { requested.set(Some(retry_key.clone())); onloadmore.call(()); }, {crate::i18n::t("Try again")} }
            }
        } else if loading {
            div { class: "ui-list-status", role: "status", {crate::i18n::t("Loading more…")} }
        } else if has_more {
            div { key: "sentinel-{sentinel_key}", class: "ui-list-status",
                onvisible: move |event| { if automatic && event.is_intersecting().unwrap_or(false) { request.call(()); } },
                Button { variant: ButtonVariant::Secondary, onclick: move |_| request.call(()), {crate::i18n::t("Load more")} }
            }
        } else {
            p { class: "ui-list-status", role: "status", {crate::i18n::tr("All {0} items loaded", &[("0", format!("{:}", item_count))])} }
        }
    } }
}
