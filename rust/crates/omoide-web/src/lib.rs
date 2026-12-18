//! Client-rendered Dioxus app. Only the API DTO crate is shared with the server.

pub mod actions;
pub mod api;
pub mod config;
pub mod data;
pub mod detail;
pub mod history;
pub mod i18n;
pub mod interop;
pub mod library;
pub mod organize;
pub mod people;
pub mod review;
pub mod routes;
pub mod search;
pub mod settings;
mod shell;
pub mod statistics;
pub mod tasks;
pub mod theme;
pub mod ui;

use config::RuntimeConfig;
use dioxus::prelude::*;
use routes::Route;
use theme::ThemeMode;

#[component]
pub fn App() -> Element {
    let language = use_context_provider(|| Signal::new(i18n::Language::load()));
    use_effect(move || language().apply());
    let mut boot = use_resource(RuntimeConfig::load);
    rsx! {
        document::Title { "Omoide" }
        document::Stylesheet { href: asset!("/assets/app.css") }
        document::Stylesheet { href: asset!("/assets/ui.css") }
        document::Stylesheet { href: asset!("/assets/interop.css") }
        document::Stylesheet { href: asset!("/assets/tasks.css") }
        document::Stylesheet { href: asset!("/assets/library.css") }
        document::Stylesheet { href: asset!("/assets/detail.css") }
        document::Stylesheet { href: asset!("/assets/search.css") }
        document::Stylesheet { href: asset!("/assets/people.css") }
        document::Stylesheet { href: asset!("/assets/organize.css") }
        document::Stylesheet { href: asset!("/assets/review.css") }
        document::Stylesheet { href: asset!("/assets/settings.css") }
        document::Stylesheet { href: asset!("/assets/layout.css") }
        match boot() {
            None => rsx! { main { class: "boot", role: "status", {crate::i18n::t("Connecting to Omoide…")} } },
            Some(Err(error)) => rsx! {
                main { class: "boot",
                    h1 { {crate::i18n::t("Unable to connect to Omoide")} }
                    p { role: "alert", "{error}" }
                    button { onclick: move |_| boot.restart(), {crate::i18n::t("Try again")} }
                }
            },
            Some(Ok(config)) => rsx! { ReadyApp { config } },
        }
    }
}

#[component]
fn ReadyApp(config: RuntimeConfig) -> Element {
    let language = use_context_provider(|| {
        try_consume_context::<Signal<i18n::Language>>()
            .unwrap_or_else(|| Signal::new(i18n::Language::load()))
    });
    use_effect(move || language().apply());
    let config = use_context_provider(|| config);
    use_context_provider(|| api::ApiClient::new(config.presentation_mode));
    use_context_provider(history::ViewMemory::default);
    use_context_provider(people::FaceReviewStore::default);
    let mode = use_context_provider(|| Signal::new(ThemeMode::load()));
    use_effect(move || mode().apply());
    rsx! { ui::ToastProvider { tasks::TaskEventsProvider { library::LibraryProvider { search::SearchProvider { Router::<Route> {} } } } } }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dioxus::core::{Mutation, Mutations};
    use std::rc::Rc;

    fn render_text(path: &str, presentation: bool) -> Vec<String> {
        let config = RuntimeConfig::from_value(&serde_json::json!({
            "VITE_API_PRESENTATION_MODE": presentation.to_string(),
            "VITE_API_ENABLE_PEOPLE": "true"
        }))
        .unwrap();
        let mut dom = VirtualDom::new_with_props(ReadyApp, ReadyAppProps { config });
        let history: Rc<dyn dioxus::history::History> =
            Rc::new(dioxus::history::MemoryHistory::with_initial_path(path));
        dom.provide_root_context(history);
        let mut mutations = Mutations::default();
        dom.rebuild(&mut mutations);
        mutations
            .edits
            .into_iter()
            .filter_map(|edit| match edit {
                Mutation::CreateTextNode { value, .. } => Some(value),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn router_adapter_mounts_the_shell_and_outlet_with_write_boundaries() {
        // Exercise Dioxus's real Router/Layout/Outlet and context hooks, not
        // just parsing. A wrong generic router context would lose the page.
        let texts = render_text("/medium/42?t=12.5", false);
        assert!(texts.iter().any(|text| text == "Media detail"), "{texts:?}");
        let writable = render_text("/configuration", false);
        assert_eq!(
            writable
                .iter()
                .filter(|text| *text == "Configuration")
                .count(),
            3 // Both navigation trees and the translated page heading.
        );
        let readonly = render_text("/configuration", true);
        assert!(
            !readonly.iter().any(|text| text == "Configuration"),
            "{readonly:?}"
        );
        assert!(
            !readonly.iter().any(|text| text == "Maintenance"),
            "{readonly:?}"
        );
    }

    #[test]
    fn component_demo_mounts_every_section_with_the_real_contexts() {
        let texts = render_text("/_ui", false);
        for title in [
            "Buttons and icons",
            "Text fields and selection",
            "Autocomplete and chips",
            "Tabs",
            "Dialogs, drawers and menus",
            "Notifications and loading",
            "Pagination-free infinite list",
        ] {
            assert!(
                texts.iter().any(|text| text == title),
                "Missing {title}: {texts:?}"
            );
        }
    }
}
