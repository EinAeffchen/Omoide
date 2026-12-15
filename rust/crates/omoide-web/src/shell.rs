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
        a { class: "skip-link", href: "#main-content", {crate::i18n::t("Skip to content")} }
        div { class: if collapsed() { "app-shell nav-collapsed" } else { "app-shell" },
            aside { id: "sidebar", class: "sidebar",
                Link { to: Route::Home { params: RouteQuery::default() }, class: "brand", aria_label: crate::i18n::t("Omoide home"),
                    img {
                        src: if theme() == ThemeMode::Dark { asset!("/assets/brand/logo-dark.png") }
                            else { asset!("/assets/brand/logo-light.png") },
                        alt: "Omoide", width: "196", height: "99"
                    }
                }
                Navigation {}
                footer { class: "sidebar-footer",
                    span { {crate::i18n::tr("Omoide · {0}", &[("0", config.app_version.to_string())])} }
                    IconButton { label: crate::i18n::t("Hide navigation"), icon: IconKind::Sidebar, onclick: move |_| set_collapsed(true) }
                }
            }
            Drawer { open: drawer(), title: crate::i18n::t("Navigation"), onclose: move |_| drawer.set(false),
                Link { to: Route::Home { params: RouteQuery::default() }, class: "brand", aria_label: crate::i18n::t("Omoide home"),
                    img { src: if theme() == ThemeMode::Dark { asset!("/assets/brand/logo-dark.png") }
                        else { asset!("/assets/brand/logo-light.png") }, alt: "Omoide", width: "196", height: "99" }
                }
                Navigation {}
                if collapsed() {
                    button { class: "ui-button secondary nav-pin", r#type: "button",
                        onclick: move |_| { set_collapsed(false); drawer.set(false); }, {crate::i18n::t("Keep navigation open")} }
                }
            }
            div { class: "main-column",
                AppBar {
                    button { class: "nav-open ui-icon-button", r#type: "button", aria_label: crate::i18n::t("Open navigation"), title: crate::i18n::t("Open navigation"),
                        aria_haspopup: "dialog", aria_expanded: drawer().to_string(),
                        onclick: move |_| drawer.set(true), Icon { kind: IconKind::Menu } }
                    if binary {
                        IconButton { label: crate::i18n::t("Go back"), icon: IconKind::ChevronLeft, disabled: !history.can_go_back(), onclick: move |_| history.go_back() }
                        IconButton { label: crate::i18n::t("Go forward"), icon: IconKind::ChevronRight, disabled: !history.can_go_forward(), onclick: move |_| history.go_forward() }
                    }
                    crate::search::HeaderSearch {}
                    // Right-aligned; Tasks sits at the edge its drawer opens from.
                    div { class: "app-header-actions",
                        crate::i18n::LanguageSelector {}
                        if config.presentation_mode { Chip { label: crate::i18n::t("Read-only") } }
                        IconButton {
                            label: if theme() == ThemeMode::Dark { crate::i18n::t("Switch to light theme") } else { crate::i18n::t("Switch to dark theme") },
                            icon: if theme() == ThemeMode::Dark { IconKind::Sun } else { IconKind::Moon },
                            onclick: move |_| { let next = theme().toggled(); theme.set(next); },
                        }
                        if !config.presentation_mode { crate::tasks::TaskControls {} }
                    }
                }
                main { id: "main-content", tabindex: "-1",
                    if blocked {
                        section { class: "page empty-state",
                            h1 { {crate::i18n::t("Read-only mode")} }
                            p { {crate::i18n::t("These tools are disabled while Omoide is in presentation mode.")} }
                            Link { to: Route::Home { params: RouteQuery::default() }, {crate::i18n::t("Back to home")} }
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
            crate::i18n::text("Library"),
            vec![
                (
                    crate::i18n::text("Images"),
                    Route::Images {
                        params: RouteQuery::default(),
                    },
                    false,
                ),
                (
                    crate::i18n::text("Videos"),
                    Route::Videos {
                        params: RouteQuery::default(),
                    },
                    false,
                ),
                (
                    crate::i18n::text("Favorites"),
                    Route::Favorites {
                        params: RouteQuery::default(),
                    },
                    false,
                ),
                (crate::i18n::text("Albums"), Route::Albums {}, false),
                (crate::i18n::text("Events"), Route::Events {}, false),
                (crate::i18n::text("Highlights"), Route::Highlights {}, false),
            ],
        ),
        (
            crate::i18n::text("Explore"),
            vec![
                (crate::i18n::text("People"), Route::People {}, true),
                (crate::i18n::text("Places"), Route::Places {}, false),
                (
                    crate::i18n::text("Map"),
                    Route::Map {
                        params: Default::default(),
                    },
                    false,
                ),
                (crate::i18n::text("Tags"), Route::Tags {}, false),
            ],
        ),
        (
            crate::i18n::text("Review"),
            vec![
                (
                    crate::i18n::text("Unassigned faces"),
                    Route::OrphanFaces {},
                    true,
                ),
                (
                    crate::i18n::text("Photos without people"),
                    Route::NoPersons {},
                    true,
                ),
                (
                    crate::i18n::text("Add locations"),
                    Route::MapEditor {
                        params: Default::default(),
                    },
                    false,
                ),
                (crate::i18n::text("Cleanup"), Route::Duplicates {}, false),
            ],
        ),
        (
            crate::i18n::text("System"),
            vec![
                (crate::i18n::text("Statistics"), Route::Statistics {}, false),
                (
                    crate::i18n::text("Configuration"),
                    Route::Configuration {},
                    false,
                ),
            ],
        ),
    ];
    rsx! {
        nav { aria_label: crate::i18n::t("Main navigation"),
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
                    h2 { {crate::i18n::t("Development")} }
                    Link { to: Route::UiDemo {}, class: if active == Some("/_ui") { "nav-link active" } else { "nav-link" }, {crate::i18n::t("UI components")} }
                    Link { to: Route::InteropDemo {}, class: if active == Some("/_interop") { "nav-link active" } else { "nav-link" }, {crate::i18n::t("Map and graph")} }
                }
            }
        }
    }
}
