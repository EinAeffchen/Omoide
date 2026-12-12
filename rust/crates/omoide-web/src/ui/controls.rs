use super::{Choice, Tone, focus_id};
use dioxus::prelude::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ButtonVariant {
    #[default]
    Primary,
    Secondary,
    Quiet,
    Danger,
}
impl ButtonVariant {
    fn class(self) -> &'static str {
        match self {
            Self::Primary => "primary",
            Self::Secondary => "secondary",
            Self::Quiet => "quiet",
            Self::Danger => "danger",
        }
    }
}

#[component]
pub fn Button(
    children: Element,
    #[props(default)] onclick: EventHandler<MouseEvent>,
    #[props(default)] variant: ButtonVariant,
    #[props(default)] disabled: bool,
    #[props(default)] loading: bool,
    #[props(default = "button".into())] kind: String,
) -> Element {
    rsx! { button { class: "ui-button {variant.class()}", r#type: kind,
        disabled: disabled || loading, aria_busy: loading.to_string(), onclick,
        if loading { span { class: "ui-spinner", aria_hidden: "true" } }
        {children}
    } }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconKind {
    Menu,
    Close,
    Sun,
    Moon,
    Plus,
    More,
    Check,
    Search,
    Image,
    Tasks,
    Heart,
    ChevronLeft,
    ChevronRight,
    ArrowLeft,
    Info,
    ImageOff,
    Retry,
    Undo,
    Sidebar,
    SelectBox,
}

#[component]
pub fn Icon(kind: IconKind) -> Element {
    let path = match kind {
        IconKind::Heart => "M12 20s-7-4.4-7-10a4 4 0 0 1 7-2.6A4 4 0 0 1 19 10c0 5.6-7 10-7 10Z",
        IconKind::ChevronLeft => "m15 5-7 7 7 7",
        IconKind::ChevronRight => "m9 5 7 7-7 7",
        IconKind::ArrowLeft => "M19 12H5m6-6-6 6 6 6",
        IconKind::Info => "M12 21a9 9 0 1 0 0-18 9 9 0 0 0 0 18Zm0-10v6m0-9.5v.5",
        IconKind::ImageOff => "M4 5h16v14H4zM4 15l5-5 7 9M3 3l18 18",
        IconKind::Retry => {
            "M4 12a8 8 0 0 1 14-5.3L20 9M20 4v5h-5M20 12a8 8 0 0 1-14 5.3L4 15m0 5v-5h5"
        }
        IconKind::Undo => "M9 14 4 9l5-5M4 9h11a5 5 0 0 1 0 10h-3",
        IconKind::Sidebar => "M4 5h16v14H4zM9 5v14",
        IconKind::SelectBox => "M4 4h16v16H4zm4 8 3 3 5-6",
        IconKind::Menu => "M4 6h16M4 12h16M4 18h16",
        IconKind::Close => "m6 6 12 12M6 18 18 6",
        IconKind::Sun => {
            "M12 2v2m0 16v2M2 12h2m16 0h2M5 5l1.5 1.5m11 11L19 19M5 19l1.5-1.5m11-11L19 5M16 12a4 4 0 1 1-8 0 4 4 0 0 1 8 0"
        }
        IconKind::Moon => "M20.5 13a9 9 0 0 1-9.5-9.5A9 9 0 1 0 20.5 13Z",
        IconKind::Plus => "M12 5v14M5 12h14",
        IconKind::More => "M5 11v2m7-2v2m7-2v2",
        IconKind::Check => "m5 12 4 4L19 6",
        IconKind::Search => "M17 10a7 7 0 1 1-14 0 7 7 0 0 1 14 0m-2 5 6 6",
        IconKind::Image => "M4 5h16v14H4zM4 15l5-5 7 9M14 13l3-3 3 4M15 8h.01",
        IconKind::Tasks => "M9 4h6v4H9zM7 6H5v16h14V6h-2M8 12h8M8 17h8",
    };
    rsx! { svg { class: "ui-icon", view_box: "0 0 24 24", fill: "none", stroke: "currentColor",
        stroke_width: "1.8", stroke_linecap: "round", stroke_linejoin: "round", "aria-hidden": "true",
        path { d: path }
    } }
}

#[component]
pub fn IconButton(
    label: String,
    icon: IconKind,
    #[props(default)] onclick: EventHandler<MouseEvent>,
    #[props(default)] disabled: bool,
) -> Element {
    rsx! { button { class: "ui-icon-button", r#type: "button", aria_label: label.clone(), title: label,
        disabled, onclick, Icon { kind: icon }
    } }
}

#[component]
pub fn TextField(
    id: String,
    label: String,
    value: String,
    oninput: EventHandler<String>,
    #[props(default)] placeholder: String,
    #[props(default)] error: Option<String>,
    #[props(default)] hint: Option<String>,
    #[props(default)] disabled: bool,
    #[props(default)] required: bool,
    #[props(default)] readonly: bool,
    #[props(default = "text".into())] kind: String,
) -> Element {
    let described_by = (error.is_some() || hint.is_some()).then(|| format!("{id}-help"));
    let invalid = error.is_some();
    rsx! { div { class: "ui-field",
        label { r#for: id.clone(), "{label}" if required { span { aria_hidden: "true", " *" } } }
        input { id: id.clone(), class: "ui-input", r#type: kind, value, placeholder, disabled, required, readonly,
            aria_invalid: invalid.to_string(), aria_describedby: described_by,
            oninput: move |event| oninput.call(event.value()) }
        if let Some(message) = error { span { id: "{id}-help", class: "ui-field-error", "{message}" } }
        else if let Some(message) = hint { span { id: "{id}-help", class: "ui-hint", "{message}" } }
    } }
}

#[component]
pub fn Select(
    id: String,
    label: String,
    value: String,
    options: Vec<Choice>,
    onchange: EventHandler<String>,
    #[props(default)] disabled: bool,
) -> Element {
    let selected_value = value.clone();
    rsx! { div { class: "ui-field",
        label { r#for: id.clone(), "{label}" }
        select { id, class: "ui-input", value, disabled, onchange: move |event| onchange.call(event.value()),
            for option in options { option { key: "{option.value}", selected:option.value==selected_value, value: option.value, disabled: option.disabled, "{option.label}" } }
        }
    } }
}

#[component]
pub fn Switch(
    label: String,
    checked: bool,
    onchange: EventHandler<bool>,
    #[props(default)] disabled: bool,
) -> Element {
    rsx! { label { class: "ui-switch",
        input { r#type: "checkbox", role: "switch", checked, disabled,
            onchange: move |event| onchange.call(event.checked()) }
        span { class: "ui-switch-track", aria_hidden: "true" }
        span { "{label}" }
    } }
}

#[component]
pub fn Slider(
    id: String,
    label: String,
    value: f64,
    oninput: EventHandler<f64>,
    #[props(default = 0.0)] min: f64,
    #[props(default = 100.0)] max: f64,
    #[props(default = 1.0)] step: f64,
    #[props(default)] disabled: bool,
) -> Element {
    rsx! { div { class: "ui-field",
        label { r#for: id.clone(), "{label}" span { class: "ui-slider-value", "{value}" } }
        input { id, r#type: "range", class: "ui-slider", min, max, step, value, disabled,
            oninput: move |event| { if let Ok(value) = event.value().parse::<f64>() { oninput.call(value); } } }
    } }
}

#[component]
pub fn Chip(
    label: String,
    #[props(default)] tone: Tone,
    #[props(default)] onremove: Option<EventHandler<()>>,
) -> Element {
    rsx! { span { class: "ui-chip {tone.class()}", "{label}"
        if let Some(remove) = onremove {
            button { r#type: "button", aria_label: crate::i18n::tr("Remove {0}", &[("0", label.to_string())]), onclick: move |_| remove.call(()),
                Icon { kind: IconKind::Close } }
        }
    } }
}

#[component]
pub fn Tabs(
    id: String,
    label: String,
    selected: String,
    options: Vec<Choice>,
    onchange: EventHandler<String>,
) -> Element {
    let keyboard_options = options.clone();
    let keyboard_id = id.clone();
    let keyboard_selected = selected.clone();
    rsx! { div { class: "ui-tabs", role: "tablist", aria_label: label,
        onkeydown: move |event: KeyboardEvent| {
            let enabled = keyboard_options.iter().filter(|item| !item.disabled).collect::<Vec<_>>();
            let current = enabled.iter().position(|item| item.value == keyboard_selected).unwrap_or(0);
            if let Some(next) = tab_target(current, enabled.len(), &event.key()) {
                event.prevent_default();
                onchange.call(enabled[next].value.clone());
                focus_id(&format!("{keyboard_id}-tab-{}", enabled[next].value));
            }
        },
        for option in options {
            button { key: "{option.value}", class: "ui-tab", role: "tab", r#type: "button",
                id: "{id}-tab-{option.value}", aria_controls: "{id}-panel-{option.value}",
                aria_selected: (selected == option.value).to_string(),
                tabindex: if selected == option.value { "0" } else { "-1" }, disabled: option.disabled,
                onclick: move |_| onchange.call(option.value.clone()), "{option.label}" }
        }
    } }
}

fn tab_target(current: usize, len: usize, key: &Key) -> Option<usize> {
    if len == 0 {
        return None;
    }
    match key {
        Key::ArrowRight => Some((current + 1) % len),
        Key::ArrowLeft => Some((current + len - 1) % len),
        Key::Home => Some(0),
        Key::End => Some(len - 1),
        _ => None,
    }
}

#[component]
pub fn TabPanel(id: String, value: String, selected: String, children: Element) -> Element {
    rsx! { div { role: "tabpanel", id: "{id}-panel-{value}", aria_labelledby: "{id}-tab-{value}",
    tabindex: "0", hidden: value != selected, {children} } }
}

#[component]
pub fn AppBar(children: Element) -> Element {
    rsx! { header { class: "app-header", {children} } }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tabs_wrap_and_handle_empty_or_single_choices() {
        assert_eq!(tab_target(0, 3, &Key::ArrowLeft), Some(2));
        assert_eq!(tab_target(2, 3, &Key::ArrowRight), Some(0));
        assert_eq!(tab_target(1, 3, &Key::Home), Some(0));
        assert_eq!(tab_target(0, 3, &Key::End), Some(2));
        assert_eq!(tab_target(0, 0, &Key::ArrowRight), None);
        assert_eq!(tab_target(0, 1, &Key::ArrowLeft), Some(0));
    }
}
