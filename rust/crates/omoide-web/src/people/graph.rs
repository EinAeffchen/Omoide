use crate::{
    api::{ApiClient, RequestAbort},
    config::RuntimeConfig,
    interop::{
        RendererEvent,
        g6::{GraphOptions, RelationshipCanvas, bounded_graph},
    },
    routes::Route,
    theme::ThemeMode,
    ui::{Button, ButtonVariant, Choice, Select},
};
use dioxus::prelude::*;
#[component]
pub fn PersonGraph(id: i64, revision: u64) -> Element {
    let api = use_context::<ApiClient>();
    let config = use_context::<RuntimeConfig>();
    let theme = use_context::<Signal<ThemeMode>>();
    let nav = use_navigator();
    let mut depth = use_signal(|| 3_u8);
    let mut spacing = use_signal(|| 140_f64);
    let mut weight = use_signal(|| 1_i64);
    let mut labels = use_signal(|| true);
    let mut fit = use_signal(|| 0_u32);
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
    rsx! {section{aria_label:"Relationship Graph",h2{"Relationship Graph"}p{"Stronger shared-photo bonds have thicker edges. Hover to highlight connections; click a person to open them."}
        div{class:"library-toolbar",Select{id:"relationship-depth",label:"Generations",value:depth().to_string(),options:(1..=5).map(|v|Choice::new(v.to_string(),v.to_string())).collect(),onchange:move |v:String|{if let Ok(v)=v.parse(){depth.set(v);}}}
            label{input{r#type:"checkbox",checked:labels(),onchange:move |e|labels.set(e.checked())}"Show edge weights"}
            label{"Force link distance: {spacing()}px" input{r#type:"range",min:"90",max:"260",step:"10",value:spacing(),onchange:move |e|{if let Ok(v)=e.value().parse(){spacing.set(v);}}}}
            label{"Minimum shared photos: {weight()}" input{r#type:"range",min:"1",max,step:"1",value:weight().min(max),onchange:move |e|{if let Ok(v)=e.value().parse(){weight.set(v);}}}}
            Button{variant:ButtonVariant::Secondary,onclick:move |_|fit+=1,"Reset view"}Button{variant:ButtonVariant::Quiet,onclick:move |_|data.restart(),"Refresh relationships"}
        }
        if data.pending(){p{role:"status","Loading relationships…"}}
        if let Some(Err(e))=data(){p{role:"alert","{e}"}}
        if let Some(graph)=positioned(){
            if graph.edges.is_empty(){p{"No relationships at this filter."}}
            RelationshipCanvas{graph:graph.clone(),options:GraphOptions{max_nodes:config.person_relationship_max_nodes as usize,min_weight:weight(),show_edge_labels:labels(),dark:theme()==ThemeMode::Dark,spacing:spacing(),fit_revision:fit(),weighted_layout:true},onevent:move |event|{if let RendererEvent::PersonClick{id}=event{nav.push(Route::PersonDetail{id:id.to_string()});}}}
            ul{class:"relationship-people",for node in graph.nodes{li{Link{to:Route::PersonDetail{id:node.id.to_string()},{node.name.unwrap_or_else(||"Unnamed person".into())}}}}}
        }
    }}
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
