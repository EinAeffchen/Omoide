use super::{Button, ButtonVariant, Choice, IconButton, IconKind, focus_id, use_ui_id};
use dioxus::prelude::*;
use std::rc::Rc;

/// Native modal supplies focus containment, inert background and focus return.
/// Keep it mounted and control `open`; Escape/backdrop request `onclose`.
#[component]
pub fn Dialog(
    open: bool,
    title: String,
    onclose: EventHandler<()>,
    children: Element,
    #[props(default)] busy: bool,
    #[props(default)] drawer: bool,
    #[props(default)] right: bool,
    #[props(default)] class: String,
    #[props(default)] onkeydown: EventHandler<KeyboardEvent>,
) -> Element {
    let id = use_ui_id("dialog");
    let mut mounted = use_signal(|| None::<Rc<MountedData>>);
    use_effect(use_reactive((&open,), move |(open,)| {
        if let Some(data) = mounted() {
            sync_dialog(&data, open);
        }
    }));
    use_drop(move || {
        if let Some(data) = mounted.peek().as_ref() {
            sync_dialog(data, false);
        }
    });
    let base_class = if drawer && right {
        "ui-dialog ui-drawer ui-drawer-right"
    } else if drawer {
        "ui-dialog ui-drawer"
    } else {
        "ui-dialog"
    };
    rsx! { dialog { class: "{base_class} {class}",
        aria_labelledby: "{id}-title", aria_busy: busy.to_string(),
        onmounted: move |event| mounted.set(Some(event.data())),
        oncancel: move |event| { event.prevent_default(); if !busy { onclose.call(()); } },
        onkeydown: move |event: KeyboardEvent| {
            if event.key() == Key::Tab && let Some(data) = mounted()
                && trap_dialog_tab(&data, event.modifiers().shift()) { event.prevent_default(); }
            onkeydown.call(event);
        },
        onclick: move |_| { if !busy { onclose.call(()); } },
        div { class: "ui-dialog-inner", onclick: move |event| event.stop_propagation(),
            div { class: "ui-dialog-header",
                h2 { id: "{id}-title", "{title}" }
                IconButton { label: crate::i18n::t("Close dialog"), icon: IconKind::Close, disabled: busy,
                    onclick: move |_| onclose.call(()) }
            }
            {children}
        }
    } }
}

#[cfg(target_arch = "wasm32")]
fn sync_dialog(data: &MountedData, open: bool) {
    use wasm_bindgen::JsCast;
    if let Some(element) = data
        .downcast::<web_sys::Element>()
        .and_then(|e| e.dyn_ref::<web_sys::HtmlDialogElement>())
    {
        if open && !element.open() {
            let _ = element.show_modal();
        } else if !open && element.open() {
            element.close();
        }
        if let Some(document) = web_sys::window().and_then(|w| w.document())
            && let Some(root) = document.document_element()
        {
            let any_open = document
                .query_selector("dialog[open]")
                .ok()
                .flatten()
                .is_some();
            let _ = root
                .class_list()
                .toggle_with_force("ui-modal-open", any_open);
        }
    }
}
#[cfg(not(target_arch = "wasm32"))]
fn sync_dialog(_: &MountedData, _: bool) {}

#[cfg(target_arch = "wasm32")]
fn trap_dialog_tab(data: &MountedData, backwards: bool) -> bool {
    use wasm_bindgen::JsCast;
    let Some(dialog) = data.downcast::<web_sys::Element>() else {
        return false;
    };
    let Ok(nodes) = dialog.query_selector_all("button:not(:disabled),a[href],input:not(:disabled):not([type=hidden]),select:not(:disabled),textarea:not(:disabled),[tabindex]:not([tabindex='-1'])") else { return false; };
    let focusable = (0..nodes.length())
        .filter_map(|index| nodes.item(index))
        .filter_map(|node| node.dyn_into::<web_sys::HtmlElement>().ok())
        .filter(|element| {
            let bounds = element.get_bounding_client_rect();
            bounds.width() > 0.0 && bounds.height() > 0.0
        })
        .collect::<Vec<_>>();
    let (Some(first), Some(last)) = (focusable.first(), focusable.last()) else {
        return false;
    };
    let active = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.active_element());
    let target = if backwards && active.as_ref() == Some(first.as_ref()) {
        Some(last)
    } else if !backwards && active.as_ref() == Some(last.as_ref()) {
        Some(first)
    } else {
        None
    };
    if let Some(target) = target {
        let _ = target.focus();
        true
    } else {
        false
    }
}
#[cfg(not(target_arch = "wasm32"))]
fn trap_dialog_tab(_: &MountedData, _: bool) -> bool {
    false
}

#[component]
pub fn ConfirmDialog(
    open: bool,
    title: String,
    message: String,
    onconfirm: EventHandler<()>,
    onclose: EventHandler<()>,
    #[props(default = crate::i18n::text("Confirm").into())] confirm_label: String,
    #[props(default)] loading: bool,
    #[props(default = true)] destructive: bool,
) -> Element {
    rsx! { Dialog { open, title, onclose, busy: loading,
        p { class: "ui-dialog-message", "{message}" }
        div { class: "ui-dialog-actions",
            Button { variant: ButtonVariant::Quiet, disabled: loading, onclick: move |_| onclose.call(()), {crate::i18n::t("Cancel")} }
            Button { variant: if destructive { ButtonVariant::Danger } else { ButtonVariant::Primary },
                loading, onclick: move |_| onconfirm.call(()), {crate::i18n::t(&confirm_label)} }
        }
    } }
}

#[component]
pub fn Drawer(
    open: bool,
    title: String,
    onclose: EventHandler<()>,
    children: Element,
    #[props(default)] right: bool,
) -> Element {
    rsx! { Dialog { open, title, onclose, drawer: true, right, {children} } }
}

#[component]
pub fn Menu(label: String, options: Vec<Choice>, onselect: EventHandler<String>) -> Element {
    let id = use_ui_id("menu");
    let trigger = format!("{id}-trigger");
    let mut open = use_signal(|| false);
    let mut active = use_signal(|| 0usize);
    let enabled = options
        .iter()
        .filter(|option| !option.disabled)
        .cloned()
        .collect::<Vec<_>>();
    let key_id = id.clone();
    let key_trigger = trigger.clone();
    let trigger_menu = id.clone();
    let menu_first = enabled.first().map(|o| format!("{id}-{}", o.value));
    let toggle_first = menu_first.clone();
    let toggle_id = id.clone();
    rsx! { div { class: "ui-menu-container",
        button { id: trigger, class: "ui-button secondary", r#type: "button",
            "popovertarget": id.clone(), aria_haspopup: "menu", aria_controls: id.clone(), aria_expanded: open().to_string(),
            onkeydown: move |event| { if event.key() == Key::ArrowDown {
                event.prevent_default(); set_popover(&trigger_menu, true); active.set(0);
                if let Some(first) = &menu_first { focus_id(first); }
            } }, "{label}" }
        div { id: id.clone(), class: "ui-menu", role: "menu", popover: "auto", aria_label: label,
            ontoggle: move |_| {
                let is_open = popover_open(&toggle_id);
                open.set(is_open);
                if is_open { position_menu(&toggle_id); active.set(0); if let Some(first) = &toggle_first { focus_id(first); } }
            },
            onkeydown: move |event| {
                let next = match event.key() {
                    Key::ArrowDown if !enabled.is_empty() => Some((active() + 1) % enabled.len()),
                    Key::ArrowUp if !enabled.is_empty() => Some((active() + enabled.len() - 1) % enabled.len()),
                    Key::Home if !enabled.is_empty() => Some(0),
                    Key::End if !enabled.is_empty() => Some(enabled.len() - 1),
                    Key::Escape => { event.prevent_default(); set_popover(&key_id, false); focus_id(&key_trigger); None },
                    Key::Tab => { set_popover(&key_id, false); None },
                    _ => None,
                };
                if let Some(next) = next {
                    event.prevent_default(); active.set(next); focus_id(&format!("{key_id}-{}", enabled[next].value));
                }
            },
            for option in options {
                button { key: "{option.value}", id: "{id}-{option.value}", r#type: "button", role: "menuitem",
                    disabled: option.disabled,
                    onclick: {
                        let menu = id.clone(); let trigger = format!("{id}-trigger");
                        move |_| { set_popover(&menu, false); focus_id(&trigger); onselect.call(option.value.clone()); }
                    }, "{option.label}" }
            }
        }
    } }
}

#[cfg(target_arch = "wasm32")]
fn set_popover(id: &str, open: bool) {
    use wasm_bindgen::JsCast;
    if let Some(element) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.get_element_by_id(id))
        .and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok())
    {
        if open {
            let _ = element.show_popover();
        } else {
            let _ = element.hide_popover();
        }
    }
}
#[cfg(not(target_arch = "wasm32"))]
fn set_popover(_: &str, _: bool) {}

#[cfg(target_arch = "wasm32")]
fn popover_open(id: &str) -> bool {
    web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.get_element_by_id(id))
        .is_some_and(|element| element.matches(":popover-open").unwrap_or(false))
}
#[cfg(not(target_arch = "wasm32"))]
fn popover_open(_: &str) -> bool {
    false
}

#[cfg(target_arch = "wasm32")]
fn position_menu(id: &str) {
    let Some(window) = web_sys::window() else {
        return;
    };
    let Some(document) = window.document() else {
        return;
    };
    let (Some(menu), Some(trigger)) = (
        document.get_element_by_id(id),
        document.get_element_by_id(&format!("{id}-trigger")),
    ) else {
        return;
    };
    let rect = trigger.get_bounding_client_rect();
    let width = window
        .inner_width()
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(800.0);
    let height = window
        .inner_height()
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(600.0);
    let bounds = menu.get_bounding_client_rect();
    let left = rect.left().min(width - bounds.width() - 8.0).max(8.0);
    let top = if rect.bottom() + bounds.height() + 8.0 > height {
        (rect.top() - bounds.height() - 8.0).max(8.0)
    } else {
        rect.bottom() + 8.0
    };
    let _ = menu.set_attribute("style", &format!("left:{left}px;top:{top}px;"));
}
#[cfg(not(target_arch = "wasm32"))]
fn position_menu(_: &str) {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AutocompleteSelection {
    Existing(String),
    Create(String),
}

/// Caller supplies options (including asynchronous server search results).
/// Input and selection are independent, so TagAdder can create a new tag.
#[component]
pub fn Autocomplete(
    id: String,
    label: String,
    value: String,
    options: Vec<Choice>,
    oninput: EventHandler<String>,
    onselect: EventHandler<AutocompleteSelection>,
    #[props(default)] allow_create: bool,
    #[props(default)] loading: bool,
    #[props(default)] disabled: bool,
) -> Element {
    let mut open = use_signal(|| false);
    let mut active = use_signal(|| 0usize);
    let candidates = autocomplete_candidates(&value, &options, allow_create);
    let key_candidates = candidates.clone();
    let candidate_count = candidates.len();
    let expanded = open() && !disabled;
    rsx! { div { class: "ui-field ui-autocomplete",
        label { r#for: id.clone(), "{label}" }
        input { id: id.clone(), class: "ui-input", role: "combobox", value, disabled, autocomplete: "off",
            aria_autocomplete: "list", aria_expanded: expanded.to_string(), aria_controls: "{id}-options",
            aria_activedescendant: (expanded && active() < candidate_count).then(|| format!("{id}-option-{}", active())),
            onfocus: move |_| open.set(true), onblur: move |_| open.set(false),
            oninput: move |event| { open.set(true); active.set(0); oninput.call(event.value()); },
            onkeydown: move |event| {
                if event.is_composing() {
                    return;
                }
                let len = key_candidates.len();
                match event.key() {
                    Key::ArrowDown if len > 0 => { event.prevent_default();
                        active.set(if open() { (active() + 1) % len } else { 0 }); open.set(true); },
                    Key::ArrowUp if len > 0 => { event.prevent_default();
                        active.set(if open() { (active() + len - 1) % len } else { len - 1 }); open.set(true); },
                    Key::Enter if open() && len > 0 => {
                        event.prevent_default(); onselect.call(key_candidates[active().min(len - 1)].1.clone()); open.set(false);
                    },
                    Key::Escape => { event.prevent_default(); open.set(false); },
                    _ => {}
                }
            } }
        if expanded {
            div { id: "{id}-options", role: "listbox", class: "ui-autocomplete-options", aria_label: label,
                if loading { div { role: "status", class: "ui-hint", {crate::i18n::t("Searching…")} } }
                if candidate_count == 0 && !loading { div { class: "ui-hint", {crate::i18n::t("No matches")} } }
                for (index, (label, selection)) in candidates.into_iter().enumerate() {
                    div { id: "{id}-option-{index}", role: "option", aria_selected: (active() == index).to_string(),
                        class: if active() == index { "ui-option active" } else { "ui-option" },
                        onmousedown: move |event| event.prevent_default(),
                        onmouseenter: move |_| active.set(index),
                        onclick: move |_| { onselect.call(selection.clone()); open.set(false); }, "{label}" }
                }
            }
        }
    } }
}

fn autocomplete_candidates(
    value: &str,
    options: &[Choice],
    allow_create: bool,
) -> Vec<(String, AutocompleteSelection)> {
    let query = value.trim().to_lowercase();
    let mut candidates = options
        .iter()
        .filter(|option| !option.disabled && option.label.to_lowercase().contains(&query))
        .map(|option| {
            (
                option.label.clone(),
                AutocompleteSelection::Existing(option.value.clone()),
            )
        })
        .collect::<Vec<_>>();
    if allow_create
        && !query.is_empty()
        && !options
            .iter()
            .any(|o| o.label.trim().to_lowercase() == query)
    {
        candidates.push((
            crate::i18n::tr("Create “{0}”", &[("0", value.trim().to_string())]),
            AutocompleteSelection::Create(value.trim().into()),
        ));
    }
    candidates
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn autocomplete_avoids_duplicate_creation_and_keeps_stable_ids() {
        let choices = vec![Choice::new("42", "Travel"), Choice::new("7", "日本")];
        assert_eq!(
            autocomplete_candidates(" TRAVEL ", &choices, true),
            vec![(
                "Travel".into(),
                AutocompleteSelection::Existing("42".into())
            )]
        );
        assert_eq!(
            autocomplete_candidates("日本", &choices, true)[0].1,
            AutocompleteSelection::Existing("7".into())
        );
        assert_eq!(
            autocomplete_candidates(" Beach ", &choices, true)[0].1,
            AutocompleteSelection::Create("Beach".into())
        );
        assert!(autocomplete_candidates("missing", &choices, false).is_empty());
    }
}
