use crate::{
    config::RuntimeConfig,
    routes::{Route, RouteQuery},
    theme::ThemeMode,
    ui::{AppBar, Button, Chip, Drawer, Icon, IconButton, IconKind},
};
use dioxus::prelude::*;

#[component]
pub fn Layout() -> Element {
    let config = use_context::<RuntimeConfig>();
    let mut theme = use_context::<Signal<ThemeMode>>();
    let mut drawer = use_signal(|| false);
    let route = use_route::<Route>();
    // Reading the route in the effect closes mobile navigation on back/forward
    // and resets page scroll, including searches whose query changed.
    use_effect(use_reactive((&route,), move |(_,)| {
        drawer.set(false);
        #[cfg(target_arch = "wasm32")]
        if let Some(window) = web_sys::window() {
            window.scroll_to_with_x_and_y(0.0, 0.0);
        }
    }));
    let blocked = config.presentation_mode && route.requires_write();
    rsx! {
        a { class: "skip-link", href: "#main-content", "Skip to content" }
        div { class: "app-shell",
            aside { id: "sidebar", class: "sidebar",
                Link { to: Route::Home { params: RouteQuery::default() }, class: "brand", aria_label: "Omoide home",
                    img {
                        src: if theme() == ThemeMode::Dark { asset!("/assets/omoide_header_dark.png") }
                            else { asset!("/assets/omoide_header_light.png") },
                        alt: "Omoide", width: "140"
                    }
                }
                Navigation {}
                footer { class: "sidebar-footer", "Omoide · {config.app_version}" }
            }
            Drawer { open: drawer(), title: "Navigation", onclose: move |_| drawer.set(false),
                Link { to: Route::Home { params: RouteQuery::default() }, class: "brand", aria_label: "Omoide home",
                    img { src: if theme() == ThemeMode::Dark { asset!("/assets/omoide_header_dark.png") }
                        else { asset!("/assets/omoide_header_light.png") }, alt: "Omoide", width: "140" }
                }
                Navigation {}
            }
            div { class: "main-column",
                AppBar {
                    button { class: "mobile-only ui-icon-button", r#type: "button", aria_label: "Open navigation",
                        aria_haspopup: "dialog", aria_expanded: drawer().to_string(),
                        onclick: move |_| drawer.set(true), Icon { kind: IconKind::Menu } }
                    SearchForm {}
                    if !config.presentation_mode { crate::library::SelectionControls {} }
                    if !config.presentation_mode { crate::tasks::TaskControls {} }
                    if config.presentation_mode { Chip { label: "Read-only" } }
                    IconButton {
                        label: if theme() == ThemeMode::Dark { "Switch to light theme" } else { "Switch to dark theme" },
                        icon: if theme() == ThemeMode::Dark { IconKind::Sun } else { IconKind::Moon },
                        onclick: move |_| { let next = theme().toggled(); theme.set(next); },
                    }
                }
                main { id: "main-content", tabindex: "-1",
                    if blocked {
                        section { class: "page empty-state",
                            h1 { "Read-only mode" }
                            p { "These tools are disabled while Omoide is in presentation mode." }
                            Link { to: Route::Home { params: RouteQuery::default() }, "Back to home" }
                        }
                    } else { Outlet::<Route> {} }
                    if !config.presentation_mode { crate::library::SelectionActionBar {} }
                }
            }
        }
    }
}

#[component]
fn SearchForm() -> Element {
    let config = use_context::<RuntimeConfig>();
    let route = use_route::<Route>();
    let mut query = use_signal(String::new);
    let mut category = use_signal(|| "media".to_owned());
    use_effect(use_reactive((&route,), move |(route,)| {
        if let Route::Search { params } = route {
            for (key, value) in params.0 {
                if key == "query" {
                    query.set(value.clone());
                }
                if key == "category"
                    && ["media", "person", "tag", "scene"].contains(&value.as_str())
                {
                    category.set(value);
                }
            }
        }
    }));
    let navigator = use_navigator();
    rsx! {
        form { class: "search-form", role: "search", onsubmit: move |event| {
            event.prevent_default();
            let text = query().trim().to_owned();
            if !text.is_empty() {
                navigator.push(Route::Search { params: RouteQuery(vec![
                    ("category".into(), category()), ("query".into(), text)]) });
            }
        },
            label { class: "sr-only", r#for: "search-category", "Search category" }
            select { id: "search-category", value: category(), onchange: move |event| category.set(event.value()),
                option { value: "media", "Media" }
                if config.enable_people { option { value: "person", "People" } }
                option { value: "tag", "Tags" }
                option { value: "scene", "Scenes" }
            }
            label { class: "sr-only", r#for: "library-search", "Search your library" }
            input { id: "library-search", r#type: "search", placeholder: "Search your library…",
                value: query(), oninput: move |event| query.set(event.value()) }
            Button { kind: "submit", "Search" }
        }
    }
}

#[component]
fn Navigation() -> Element {
    let config = use_context::<RuntimeConfig>();
    let route = use_route::<Route>();
    let active = route.nav_path();
    let sections = [
        (
            "Library",
            vec![
                (
                    "Images",
                    Route::Images {
                        params: RouteQuery::default(),
                    },
                ),
                (
                    "Videos",
                    Route::Videos {
                        params: RouteQuery::default(),
                    },
                ),
                (
                    "Favorites",
                    Route::Favorites {
                        params: RouteQuery::default(),
                    },
                ),
                ("Albums", Route::Albums {}),
                ("Events", Route::Events {}),
                ("Highlights", Route::Highlights {}),
                ("Tags", Route::Tags {}),
            ],
        ),
        (
            "People",
            vec![
                ("People", Route::People {}),
                ("Unassigned Faces", Route::OrphanFaces {}),
                ("No Persons Detected", Route::NoPersons {}),
            ],
        ),
        (
            "Map",
            vec![
                ("Map View", Route::Map {}),
                ("Places", Route::Places {}),
                ("Add Locations", Route::MapEditor {}),
            ],
        ),
        (
            "System",
            vec![
                ("Statistics", Route::Statistics {}),
                ("Maintenance", Route::Duplicates {}),
                ("Configuration", Route::Configuration {}),
            ],
        ),
    ];
    rsx! {
        nav { aria_label: "Main navigation",
            for (section, items) in sections {
                if section != "People" || config.enable_people {
                    section { class: "nav-section", key: "{section}",
                        h2 { "{section}" }
                        for (label, target) in items {
                            if !(config.presentation_mode && target.requires_write()
                                || !config.events_enabled && matches!(target, Route::Events {})) {
                                Link { key: "{target}",
                                    class: if active == target.nav_path() { "nav-link active" } else { "nav-link" },
                                    aria_current: if active == target.nav_path() { Some("page") } else { None },
                                    to: target, "{label}" }
                            }
                        }
                    }
                }
            }
            if cfg!(debug_assertions) {
                section { class: "nav-section",
                    h2 { "Development" }
                    Link { to: Route::UiDemo {}, class: if active == Some("/_ui") { "nav-link active" } else { "nav-link" }, "UI components" }
                    Link { to: Route::InteropDemo {}, class: if active == Some("/_interop") { "nav-link active" } else { "nav-link" }, "Map and graph" }
                }
            }
        }
    }
}
