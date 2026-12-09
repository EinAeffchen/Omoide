use super::*;
use dioxus::prelude::*;

#[component]
pub fn UiDemo() -> Element {
    let toast = use_toasts();
    let mut clicks = use_signal(|| 0usize);
    let mut busy = use_signal(|| false);
    let mut title = use_signal(|| "Summer trip".to_owned());
    let mut sort = use_signal(|| "newest".to_owned());
    let mut checked = use_signal(|| true);
    let mut threshold = use_signal(|| 42.0);
    let mut tab = use_signal(|| "summary".to_owned());
    let mut dialog = use_signal(|| false);
    let mut confirm = use_signal(|| false);
    let mut drawer = use_signal(|| false);
    let mut confirmation = use_signal(|| "No action confirmed".to_owned());
    let mut tag_query = use_signal(String::new);
    let mut tags = use_signal(|| vec!["Travel".to_owned()]);
    let mut menu_action = use_signal(|| "No menu action selected".to_owned());
    let mut inline_notice = use_signal(|| true);
    let mut list_count = use_signal(|| 8usize);
    let mut list_generation = use_signal(|| 0usize);
    let mut list_loading = use_signal(|| false);
    let mut list_fail = use_signal(|| false);
    let mut list_error = use_signal(|| None::<String>);
    let choices = vec![
        Choice::new("Travel", "Travel"),
        Choice::new("Family", "Family"),
        Choice::new("Beach", "Beach"),
        Choice::new("日本", "日本"),
    ];
    rsx! {
        document::Title { "UI components · Omoide" }
        section { class: "page ui-demo",
            div { class: "ui-demo-heading",
                div { h1 { "UI components" }
                    p { "Shared controls for the Omoide frontend. Changes here affect this demo only." } }
                Chip { label: "Component preview", tone: Tone::Neutral }
            }
            nav { class: "ui-demo-jump", aria_label: "Component sections",
                a { href: "#buttons", "Buttons" } a { href: "#forms", "Forms" }
                a { href: "#overlays", "Overlays" } a { href: "#feedback", "Feedback" }
                a { href: "#lists", "Infinite list" }
            }
            div { class: "ui-demo-grid",
                div { id: "buttons", Card { title: "Buttons and icons",
                    div { class: "ui-row",
                        Button { onclick: move |_| clicks += 1, "Primary" }
                        Button { variant: ButtonVariant::Secondary, onclick: move |_| clicks += 1, "Secondary" }
                        Button { variant: ButtonVariant::Quiet, onclick: move |_| clicks += 1, "Quiet" }
                        Button { variant: ButtonVariant::Danger, onclick: move |_| clicks += 1, "Danger" }
                        Button { disabled: true, "Disabled" }
                    }
                    div { class: "ui-row",
                        IconButton { label: "Add item", icon: IconKind::Plus, onclick: move |_| clicks += 1 }
                        Badge { label: "Pending tasks", count: 3,
                            IconButton { label: "Tasks", icon: IconKind::Menu,
                                onclick: move |_| toast.push(Tone::Neutral, "Three sample tasks are pending.") } }
                        Button { loading: busy(), onclick: move |_| clicks += 1, "Save changes" }
                    }
                    Switch { label: "Show button loading state", checked: busy(), onchange: move |value| busy.set(value) }
                    p { class: "ui-hint", role: "status", "Button clicks: {clicks}" }
                } }
                div { id: "forms", Card { title: "Text fields and selection",
                    TextField { id: "demo-title", label: "Album title", value: title(), required: true,
                        error: title().trim().is_empty().then(|| "Enter an album title.".to_owned()),
                        hint: "Clear the title to preview validation.".to_owned(), oninput: move |value| title.set(value) }
                    TextField { id: "demo-disabled", label: "Disabled field", value: "Read only preview",
                        disabled: true, oninput: move |_| {} }
                    Select { id: "demo-sort", label: "Sort order", value: sort(),
                        options: vec![Choice::new("newest", "Newest first"), Choice::new("latest", "Recently added")],
                        onchange: move |value| sort.set(value) }
                    Switch { label: "Include videos", checked: checked(), onchange: move |value| checked.set(value) }
                    Switch { label: "Disabled switch", checked: true, disabled: true, onchange: move |_| {} }
                    Slider { id: "demo-threshold", label: "Threshold", value: threshold(), oninput: move |value| threshold.set(value) }
                    p { class: "ui-hint", "Sort: {sort} · Include videos: {checked}" }
                } }
                Card { title: "Autocomplete and chips",
                    Autocomplete { id: "demo-tags", label: "Add a tag", value: tag_query(),
                        options: choices.into_iter().filter(|option| !tags().contains(&option.value)).collect::<Vec<_>>(),
                        allow_create: true, oninput: move |value| tag_query.set(value),
                        onselect: move |selection| {
                            let (AutocompleteSelection::Existing(value) | AutocompleteSelection::Create(value)) = selection;
                            if !tags().iter().any(|tag| tag.eq_ignore_ascii_case(&value)) { tags.write().push(value); }
                            tag_query.set(String::new());
                        } }
                    div { class: "ui-row",
                        for tag in tags() { Chip { key: "{tag}", label: tag.clone(),
                            onremove: move |_| tags.write().retain(|value| value != &tag) } }
                    }
                    p { class: "ui-hint", "Use arrow keys and Enter to select, or create a new tag." }
                    div { class: "ui-row",
                        Chip { label: "Imported", tone: Tone::Success }
                        Chip { label: "Review needed", tone: Tone::Warning }
                        Chip { label: "Failed", tone: Tone::Error }
                    }
                }
                Card { title: "Tabs",
                    Tabs { id: "demo-tabs", label: "Media information", selected: tab(),
                        options: vec![Choice::new("summary", "Summary"), Choice::new("details", "Details"),
                            Choice { value: "disabled".into(), label: "Disabled".into(), disabled: true }],
                        onchange: move |value| tab.set(value) }
                    TabPanel { id: "demo-tabs", value: "summary", selected: tab(), p { "A summary of your selected media." } }
                    TabPanel { id: "demo-tabs", value: "details", selected: tab(), p { "Camera information and capture details." } }
                    p { class: "ui-hint", "Arrow keys switch tabs. Home and End jump to the first and last available tab." }
                }
                div { id: "overlays", Card { title: "Dialogs, drawers and menus",
                    div { class: "ui-row",
                        Button { onclick: move |_| dialog.set(true), "Preview dialog" }
                        Button { variant: ButtonVariant::Secondary, onclick: move |_| confirm.set(true), "Confirm action" }
                        Button { variant: ButtonVariant::Secondary, onclick: move |_| drawer.set(true), "Open drawer" }
                    }
                    Menu { label: "Sample actions",
                        options: vec![Choice::new("details", "View details"), Choice::new("select", "Select all"),
                            Choice { value: "disabled".into(), label: "Unavailable action".into(), disabled: true }],
                        onselect: move |value| menu_action.set(format!("Selected: {value}")) }
                    p { class: "ui-hint", role: "status", "{menu_action}" }
                    p { class: "ui-hint", role: "status", "{confirmation}" }
                    Tooltip { text: "Keyboard users can focus this help label too.", span { "About these controls" } }
                } }
                div { id: "feedback", Card { title: "Notifications and loading",
                    div { class: "ui-row",
                        Button { onclick: move |_| toast.push(Tone::Success, "Sample album saved."), "Show success toast" }
                        Button { variant: ButtonVariant::Secondary,
                            onclick: move |_| toast.push(Tone::Error, "Sample import could not finish. Try again."), "Show error toast" }
                    }
                    if inline_notice() {
                        Snackbar { message: "This is an inline snackbar.", onclose: move |_| inline_notice.set(false),
                            action: rsx! { Button { variant: ButtonVariant::Quiet,
                                onclick: move |_| { inline_notice.set(false); toast.push(Tone::Neutral, "Sample action undone."); }, "Undo" } } }
                    }
                    p { class: "ui-hint", "Determinate progress: {threshold}%" }
                    LinearProgress { label: "Sample processing progress", value: threshold() }
                    p { class: "ui-hint", "Indeterminate progress" }
                    LinearProgress { label: "Waiting for sample processing" }
                    div { class: "ui-row", aria_label: "Loading preview", role: "status",
                        span { class: "sr-only", "Loading preview" }
                        Skeleton { width: "72px", height: "72px" }
                        div { class: "ui-skeleton-lines", Skeleton { height: "16px" } Skeleton { width: "65%", height: "16px" } }
                    }
                } }
            }
            div { id: "lists", Card { title: "Pagination-free infinite list",
                p { class: "ui-hint", "Scroll to load more sample items. The Load more button also works with a keyboard." }
                div { class: "ui-row",
                    Switch { label: "Simulate a request error", checked: list_fail(), onchange: move |value| list_fail.set(value) }
                    Switch { label: "Pause loading", checked: list_loading(), onchange: move |value| list_loading.set(value) }
                    Button { variant: ButtonVariant::Secondary, onclick: move |_| {
                        list_generation += 1; list_count.set(8); list_error.set(None); list_loading.set(false);
                    }, "Reset list" }
                }
                InfiniteList { item_count: list_count(), has_more: list_count() < 32, loading: list_loading(), error: list_error(),
                    cursor_key: format!("{}-{}", list_generation(), list_count()),
                    onloadmore: move |_| {
                        if list_fail() { list_error.set(Some("The sample request failed. Turn off the error simulation and try again.".into())); }
                        else { list_error.set(None); list_count.set((list_count() + 8).min(32)); }
                    },
                    div { class: "ui-sample-grid",
                        for item in 1..=list_count() { div { class: "ui-sample-item", key: "{item}", "Sample item {item}" } }
                    }
                }
            } }
        }
        Dialog { open: dialog(), title: "Edit sample album", onclose: move |_| dialog.set(false),
            TextField { id: "demo-dialog-title", label: "Album name", value: title(), oninput: move |value| title.set(value) }
            div { class: "ui-dialog-actions", Button { onclick: move |_| {
                dialog.set(false); toast.push(Tone::Success, "Sample album saved.");
            }, "Save album" } }
        }
        ConfirmDialog { open: confirm(), title: "Confirm sample action", message: "This only updates the demo. No library data will be changed.",
            confirm_label: "Confirm sample", onclose: move |_| confirm.set(false),
            onconfirm: move |_| { confirm.set(false); confirmation.set("Sample action confirmed".into()); } }
        Drawer { open: drawer(), title: "Sample drawer", onclose: move |_| drawer.set(false),
            p { "A modal drawer with the same focus and Escape behavior as dialogs." }
            TextField { id: "demo-drawer-search", label: "Filter samples", value: "", oninput: move |_| {} }
            Button { onclick: move |_| drawer.set(false), "Done" }
        }
    }
}
