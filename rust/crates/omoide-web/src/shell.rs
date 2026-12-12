use crate::{
    config::RuntimeConfig,
    routes::{Route, RouteQuery},
    theme::ThemeMode,
    ui::{AppBar, Chip, Drawer, Icon, IconButton, IconKind},
};
use dioxus::prelude::*;

#[component]
pub fn Layout() -> Element {
    let config = use_context::<RuntimeConfig>();
    let mut theme = use_context::<Signal<ThemeMode>>();
    let mut drawer = use_signal(|| false);
    // Wide windows can hide the sidebar; narrow ones always use the drawer (U4).
    let mut collapsed =
        use_signal(|| crate::library::preference("sidebarCollapsed").as_deref() == Some("true"));
    let mut set_collapsed = move |value: bool| {
        collapsed.set(value);
        crate::library::save_preference("sidebarCollapsed", if value { "true" } else { "false" });
    };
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
    // The desktop shell has no browser chrome, so history lives in the header
    // (moved out of the media viewer, U5).
    let api = use_context::<crate::api::ApiClient>();
    let settings = use_resource(move || async move {
        if config.presentation_mode {
            return None;
        }
        let abort = crate::api::RequestAbort::new();
        api.home_settings(abort.signal()).await.ok()
    });
    let binary = settings()
        .flatten()
        .is_some_and(|s| s.general.is_binary && !s.general.is_docker);
    let history = use_navigator();
    rsx! {
        a { class: "skip-link", href: "#main-content", "Skip to content" }
        div { class: if collapsed() { "app-shell nav-collapsed" } else { "app-shell" },
            aside { id: "sidebar", class: "sidebar",
                Link { to: Route::Home { params: RouteQuery::default() }, class: "brand", aria_label: "Omoide home",
                    img {
                        src: if theme() == ThemeMode::Dark { asset!("/assets/brand/logo-dark.png") }
                            else { asset!("/assets/brand/logo-light.png") },
                        alt: "Omoide", width: "196", height: "99"
                    }
                }
                Navigation {}
                footer { class: "sidebar-footer",
                    span { "Omoide · {config.app_version}" }
                    IconButton { label: "Hide navigation", icon: IconKind::Sidebar, onclick: move |_| set_collapsed(true) }
                }
            }
            Drawer { open: drawer(), title: "Navigation", onclose: move |_| drawer.set(false),
                Link { to: Route::Home { params: RouteQuery::default() }, class: "brand", aria_label: "Omoide home",
                    img { src: if theme() == ThemeMode::Dark { asset!("/assets/brand/logo-dark.png") }
                        else { asset!("/assets/brand/logo-light.png") }, alt: "Omoide", width: "196", height: "99" }
                }
                Navigation {}
                if collapsed() {
                    button { class: "ui-button secondary nav-pin", r#type: "button",
                        onclick: move |_| { set_collapsed(false); drawer.set(false); }, "Keep navigation open" }
                }
            }
            div { class: "main-column",
                AppBar {
                    button { class: "nav-open ui-icon-button", r#type: "button", aria_label: "Open navigation", title: "Open navigation",
                        aria_haspopup: "dialog", aria_expanded: drawer().to_string(),
                        onclick: move |_| drawer.set(true), Icon { kind: IconKind::Menu } }
                    if binary {
                        IconButton { label: "Go back", icon: IconKind::ChevronLeft, disabled: !history.can_go_back(), onclick: move |_| history.go_back() }
                        IconButton { label: "Go forward", icon: IconKind::ChevronRight, disabled: !history.can_go_forward(), onclick: move |_| history.go_forward() }
                    }
                    crate::search::HeaderSearch {}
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

/// Label, target and whether the entry needs the people features.
type NavItem = (&'static str, Route, bool);

#[component]
fn Navigation() -> Element {
    let config = use_context::<RuntimeConfig>();
    let route = use_route::<Route>();
    let active = route.nav_path();
    // Four groups instead of four plus scattered review pages (U4): review
    // work (faces, people-less photos, locations, cleanup) is one group.
    let sections: [(&str, Vec<NavItem>); 4] = [
        (
            "Library",
            vec![
                (
                    "Images",
                    Route::Images {
                        params: RouteQuery::default(),
                    },
                    false,
                ),
                (
                    "Videos",
                    Route::Videos {
                        params: RouteQuery::default(),
                    },
                    false,
                ),
                (
                    "Favorites",
                    Route::Favorites {
                        params: RouteQuery::default(),
                    },
                    false,
                ),
                ("Albums", Route::Albums {}, false),
                ("Events", Route::Events {}, false),
                ("Highlights", Route::Highlights {}, false),
            ],
        ),
        (
            "Explore",
            vec![
                ("People", Route::People {}, true),
                ("Places", Route::Places {}, false),
                (
                    "Map",
                    Route::Map {
                        params: Default::default(),
                    },
                    false,
                ),
                ("Tags", Route::Tags {}, false),
            ],
        ),
        (
            "Review",
            vec![
                ("Unassigned faces", Route::OrphanFaces {}, true),
                ("Photos without people", Route::NoPersons {}, true),
                (
                    "Add locations",
                    Route::MapEditor {
                        params: Default::default(),
                    },
                    false,
                ),
                ("Cleanup", Route::Duplicates {}, false),
            ],
        ),
        (
            "System",
            vec![
                ("Statistics", Route::Statistics {}, false),
                ("Configuration", Route::Configuration {}, false),
            ],
        ),
    ];
    rsx! {
        nav { aria_label: "Main navigation",
            for (section, items) in sections {
                section { class: "nav-section", key: "{section}",
                    h2 { "{section}" }
                    for (label, target, people) in items {
                        if !(config.presentation_mode && target.requires_write()
                            || people && !config.enable_people
                            || !config.events_enabled && matches!(target, Route::Events {})) {
                            Link { key: "{target}",
                                class: if active == target.nav_path() { "nav-link active" } else { "nav-link" },
                                aria_current: if active == target.nav_path() { Some("page") } else { None },
                                to: target, "{label}" }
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
