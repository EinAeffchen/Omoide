//! Typed G6 graph boundary. The later person page owns its filters and layout UI.
use super::{
    RendererEvent,
    canvas::{Canvas, Kind},
};
use dioxus::prelude::*;
use omoide_types::RelationshipGraph;
use serde::Serialize;
use std::collections::HashSet;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct GraphOptions {
    pub max_nodes: usize,
    pub min_weight: i64,
    pub show_edge_labels: bool,
    pub dark: bool,
    pub spacing: f64,
    pub fit_revision: u32,
    pub weighted_layout: bool,
    pub zoom_revision: i32,
    pub focus_id: Option<i64>,
}
impl Default for GraphOptions {
    fn default() -> Self {
        Self {
            max_nodes: 100,
            min_weight: 1,
            show_edge_labels: false,
            dark: true,
            spacing: 160.0,
            fit_revision: 0,
            weighted_layout: false,
            zoom_revision: 0,
            focus_id: None,
        }
    }
}

/// Cap defensively at the rendering boundary too. Keep the root even if input
/// order changes and discard dangling edges after truncation or filtering.
pub fn bounded_graph(graph: &RelationshipGraph, options: &GraphOptions) -> RelationshipGraph {
    let mut nodes = graph.nodes.clone();
    nodes.sort_by_key(|node| (node.id != graph.root_id, node.depth));
    let mut ids = HashSet::new();
    nodes.retain(|node| ids.insert(node.id));
    nodes.truncate(options.max_nodes.clamp(1, 500));
    let ids: HashSet<_> = nodes.iter().map(|n| n.id).collect();
    let edges = graph
        .edges
        .iter()
        .filter(|edge| {
            edge.source != edge.target
                && edge.weight >= options.min_weight.max(1)
                && ids.contains(&edge.source)
                && ids.contains(&edge.target)
        })
        .cloned()
        .collect();
    RelationshipGraph {
        nodes,
        edges,
        root_id: graph.root_id,
        max_depth: graph.max_depth,
    }
}

#[component]
pub fn RelationshipCanvas(
    graph: RelationshipGraph,
    #[props(default)] options: GraphOptions,
    #[props(default)] onevent: EventHandler<RendererEvent>,
) -> Element {
    #[derive(Serialize)]
    struct Data {
        graph: RelationshipGraph,
        options: GraphOptions,
    }
    let mut graph = bounded_graph(&graph, &options);
    for node in &mut graph.nodes {
        node.profile_thumbnail = node.profile_thumbnail.as_deref().map(super::thumbnail_url);
    }
    let payload = serde_json::to_string(&Data { graph, options }).unwrap_or_default();
    rsx! { Canvas { kind: Kind::Graph, payload, label: crate::i18n::t("Person relationships"), onevent } }
}

#[cfg(test)]
mod tests {
    use super::*;
    use omoide_types::{RelationshipEdge, RelationshipNode};
    #[test]
    fn cap_preserves_root_and_removes_dangling_and_weak_edges() {
        let graph = RelationshipGraph {
            root_id: 3,
            max_depth: 2,
            nodes: [1, 2, 3, 3]
                .map(|id| RelationshipNode {
                    id,
                    name: None,
                    profile_thumbnail: None,
                    depth: 1,
                })
                .to_vec(),
            edges: [(3, 1, 8), (3, 2, 1), (1, 99, 9), (3, 3, 4)]
                .map(|(source, target, weight)| RelationshipEdge {
                    source,
                    target,
                    weight,
                })
                .to_vec(),
        };
        let bounded = bounded_graph(
            &graph,
            &GraphOptions {
                max_nodes: 2,
                min_weight: 2,
                ..Default::default()
            },
        );
        assert_eq!(
            bounded.nodes.iter().map(|n| n.id).collect::<Vec<_>>(),
            vec![3, 1]
        );
        assert_eq!(bounded.edges.len(), 1);
        assert_eq!(bounded.edges[0].weight, 8);
    }
}
