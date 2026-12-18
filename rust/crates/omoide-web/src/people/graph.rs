use crate::{
    api::{ApiClient, RequestAbort},
    config::RuntimeConfig,
    interop::{
        RendererEvent,
        g6::{GraphOptions, RelationshipCanvas, bounded_graph},
    },
    routes::Route,
    theme::ThemeMode,
    ui::{Button, ButtonVariant, Choice, Select, Slider, Switch},
};
use dioxus::prelude::*;
#[component]
pub fn PersonGraph(id: i64, revision: u64) -> Element {
    let api = use_context::<ApiClient>();
    let config = use_context::<RuntimeConfig>();
    let theme = use_context::<Signal<ThemeMode>>();
    let nav = use_navigator();
    let mut depth = crate::history::use_view_signal("depth", || 1_u8);
    let mut spacing = crate::history::use_view_signal("spacing", || 190_f64);
    let mut weight = crate::history::use_view_signal("weight", || 1_i64);
    let mut labels = crate::history::use_view_signal("labels", || false);
    let mut fit = use_signal(|| 0_u32);
    let mut zoom = use_signal(|| 0_i32);
    let mut focus = crate::history::use_view_signal("focus", || None::<i64>);
    let mut data = use_resource(use_reactive((&id, &revision), move |(id, revision)| {
        let depth = depth();
        async move {
            let _ = revision;
            let abort = RequestAbort::new();
            api.person_relationships(
                id,
                depth,
                config.person_relationship_max_nodes as usize,
                abort.signal(),
            )
            .await
        }
    }));
    let graph = data().and_then(Result::ok);
    let max = graph
        .as_ref()
        .and_then(|g| g.edges.iter().map(|e| e.weight).max())
        .unwrap_or(1)
        .max(1);
    let positioned = use_memo(move || {
        let graph = data().and_then(Result::ok)?;
        let bounded = bounded_graph(
            &graph,
            &GraphOptions {
                min_weight: weight(),
                max_nodes: config.person_relationship_max_nodes as usize,
                ..Default::default()
            },
        );
        Some(connected_graph(bounded))
    });
    let visible = positioned();
    let focused = focus().filter(|id| {
        visible
            .as_ref()
            .is_some_and(|g| g.nodes.iter().any(|n| n.id == *id))
    });
    let mut people = visible
        .as_ref()
        .map(|g| g.nodes.clone())
        .unwrap_or_default();
    people.sort_by_key(|n| n.name.clone().unwrap_or_default().to_lowercase());
    let choices = std::iter::once(Choice::new("", crate::i18n::text("Everyone")))
        .chain(people.iter().map(|n| {
            Choice::new(
                n.id.to_string(),
                n.name
                    .clone()
                    .unwrap_or_else(|| crate::i18n::text("Unnamed person").into()),
            )
        }))
        .collect();
    rsx! {
        section { class: "relationship-workspace", aria_label: crate::i18n::t("Relationship Graph"),
            h2 { {crate::i18n::t("Relationship Graph")} }
            p { class: "relationship-intro", {crate::i18n::t("Explore people who appear in photos together. Start with direct connections, then expand the network.")} }
            div { class: "relationship-controls",
                Select { id: "relationship-depth", label: crate::i18n::t("Connection depth"), value: depth().to_string(),
                    options: vec![
                        Choice::new("1", crate::i18n::text("Direct connections")),
                        Choice::new("2", crate::i18n::text("Two steps")),
                        Choice::new("3", crate::i18n::text("Three steps")),
                        Choice::new("4", crate::i18n::text("Four steps")),
                        Choice::new("5", crate::i18n::text("Five steps")),
                    ],
                    onchange: move |value: String| if let Ok(value) = value.parse() { depth.set(value); weight.set(1); focus.set(None); }
                }
                div { class: "ui-field",
                    label { r#for: "relationship-weight", {crate::i18n::t("Minimum shared photos")} }
                    input { id: "relationship-weight", class: "ui-input", r#type: "number", min: "1", max, step: "1", value: weight(),
                        onchange: move |e| if let Ok(value) = e.value().parse::<i64>() { weight.set(value.clamp(1, max)); }
                    }
                }
                Select { id: "relationship-focus", label: crate::i18n::t("Highlight person"), value: focused.map(|id| id.to_string()).unwrap_or_default(),
                    options: choices, onchange: move |value: String| focus.set(value.parse().ok())
                }
            }
            details { class: "relationship-display",
                summary { {crate::i18n::t("Display options")} }
                div { class: "relationship-display-controls",
                    Slider { id: "relationship-spacing", label: crate::i18n::t("Node spacing"), value: spacing(), min: 90.0, max: 260.0, step: 10.0, oninput: move |value| spacing.set(value) }
                    Switch { label: crate::i18n::t("Show edge weights"), checked: labels(), onchange: move |value| labels.set(value) }
                    Button { variant: ButtonVariant::Quiet, disabled: data.pending(), onclick: move |_| data.restart(), {crate::i18n::t("Refresh relationships")} }
                }
            }
            if data.pending() { p { role: "status", {crate::i18n::t("Loading relationships…")} } }
            if let Some(Err(error)) = data() { p { role: "alert", "{error}" } }
            if let Some(graph) = visible {
                div { class: "relationship-viewbar",
                    p { role: "status", aria_live: "polite", {crate::i18n::tr("{0} people · {1} connections", &[("0", graph.nodes.len().to_string()), ("1", graph.edges.len().to_string())])} }
                    div { role: "group", aria_label: crate::i18n::t("Graph view"),
                        Button { variant: ButtonVariant::Secondary, onclick: move |_| zoom += 1, {crate::i18n::t("Zoom in")} }
                        Button { variant: ButtonVariant::Secondary, onclick: move |_| zoom -= 1, {crate::i18n::t("Zoom out")} }
                        Button { variant: ButtonVariant::Secondary, onclick: move |_| fit += 1, {crate::i18n::t("Fit graph")} }
                    }
                }
                if graph.edges.is_empty() {
                    p { class: "relationship-empty", {crate::i18n::t("No relationships at this filter.")} }
                    if weight() > 1 { Button { variant: ButtonVariant::Secondary, onclick: move |_| weight.set(1), {crate::i18n::t("Clear photo filter")} } }
                }
                if data().is_some_and(|g| g.is_ok_and(|g| g.nodes.len() >= config.person_relationship_max_nodes as usize)) {
                    p { class: "ui-hint", {crate::i18n::t("The network has reached the configured person limit. Reduce connection depth to explore a smaller group.")} }
                }
                RelationshipCanvas { graph: graph.clone(), options: GraphOptions {
                    max_nodes: config.person_relationship_max_nodes as usize, min_weight: weight(), show_edge_labels: labels(),
                    dark: theme() == ThemeMode::Dark, spacing: spacing(), fit_revision: fit(), weighted_layout: true,
                    zoom_revision: zoom(), focus_id: focused,
                }, onevent: move |event| if let RendererEvent::PersonClick { id } = event { nav.push(Route::PersonDetail { id: id.to_string() }); } }
                p { class: "ui-hint", {crate::i18n::t("Drag to pan, scroll to zoom. Hover or highlight a person to trace connections; click a portrait to open their page. Thicker lines mean more shared photos.")} }
                details { class: "relationship-directory",
                    summary { {crate::i18n::t("People in this view")} }
                    ul { class: "relationship-people", for node in people {
                        li { key: "{node.id}", Link { to: Route::PersonDetail { id: node.id.to_string() }, {node.name.unwrap_or_else(|| crate::i18n::text("Unnamed person").into())} } }
                    } }
                }
            }
        }
    }
}

fn connected_graph(mut graph: omoide_types::RelationshipGraph) -> omoide_types::RelationshipGraph {
    let mut reachable = std::collections::HashSet::from([graph.root_id]);
    loop {
        let before = reachable.len();
        for edge in &graph.edges {
            if reachable.contains(&edge.source) {
                reachable.insert(edge.target);
            }
            if reachable.contains(&edge.target) {
                reachable.insert(edge.source);
            }
        }
        if before == reachable.len() {
            break;
        }
    }
    graph.nodes.retain(|n| reachable.contains(&n.id));
    graph
        .edges
        .retain(|e| reachable.contains(&e.source) && reachable.contains(&e.target));
    graph
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn filtering_keeps_only_root_component_and_preserves_isolated_root() {
        let graph = omoide_types::RelationshipGraph {
            root_id: 1,
            max_depth: 3,
            nodes: (1..=4)
                .map(|id| omoide_types::RelationshipNode {
                    id,
                    name: None,
                    profile_thumbnail: None,
                    depth: 0,
                })
                .collect(),
            edges: vec![
                omoide_types::RelationshipEdge {
                    source: 1,
                    target: 2,
                    weight: 6,
                },
                omoide_types::RelationshipEdge {
                    source: 3,
                    target: 4,
                    weight: 3,
                },
            ],
        };
        let filtered = connected_graph(graph.clone());
        assert_eq!(
            filtered.nodes.iter().map(|n| n.id).collect::<Vec<_>>(),
            vec![1, 2]
        );
        assert_eq!(filtered.edges.len(), 1);
        let mut isolated = graph;
        isolated.edges.clear();
        let filtered = connected_graph(isolated);
        assert_eq!(filtered.nodes.len(), 1);
        assert_eq!(filtered.nodes[0].id, 1);
    }
}
