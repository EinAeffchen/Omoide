//! Internal acceptance page for P5-3; all data comes from read-only API routes.
use super::{
    RendererEvent,
    g6::{GraphOptions, RelationshipCanvas},
    leaflet::{Coordinate, LeafletMap, MapOptions, Viewport},
};
use crate::{
    api::ApiClient,
    config::RuntimeConfig,
    routes::Route,
    theme::ThemeMode,
    ui::{Button, Card, Choice, Select, Slider, Switch, TextField},
};
use dioxus::prelude::*;
use omoide_types::RelationshipGraph;

#[component]
pub fn InteropDemo() -> Element {
    let config = use_context::<RuntimeConfig>();
    let api = use_context::<ApiClient>();
    let theme = use_context::<Signal<ThemeMode>>();
    let mut viewport = use_signal(|| None::<Viewport>);
    let mut selection = use_signal(|| None::<Coordinate>);
    let mut tiles = use_signal(|| true);
    let mut editing = use_signal(|| false);
    let mut fit_map = use_signal(|| 0_u32);
    let mut person = use_signal(|| "1".to_owned());
    let mut depth = use_signal(|| 2_u8);
    let mut min_weight = use_signal(|| 1.0);
    let mut labels = use_signal(|| false);
    let mut fit_graph = use_signal(|| 0_u32);
    let mut mounted_views = use_signal(|| true);
    let mut last_event = use_signal(|| "No selection yet".to_owned());
    let mut locations = use_resource(move || {
        let bounds = viewport();
        async move { api.media_locations(bounds, None).await }
    });
    let cap = config
        .person_relationship_max_nodes
        .floor()
        .clamp(1.0, 500.0) as usize;
    let mut relationships = use_resource(move || {
        let id = person().parse::<i64>().ok().filter(|id| *id > 0);
        let depth = depth();
        async move {
            match id {
                Some(id) => api
                    .person_relationships(id, depth, cap, None)
                    .await
                    .map(Some),
                None => Ok(None),
            }
        }
    });
    let points = locations().and_then(Result::ok).unwrap_or_default();
    let graph = relationships()
        .and_then(Result::ok)
        .flatten()
        .unwrap_or(RelationshipGraph {
            nodes: vec![],
            edges: vec![],
            root_id: 1,
            max_depth: depth().into(),
        });
    let map_options = MapOptions {
        editable: editing() && !config.presentation_mode,
        selection: selection(),
        fit_revision: fit_map(),
        tile_url: tiles().then(|| MapOptions::default().tile_url.unwrap()),
        ..Default::default()
    };
    let graph_options = GraphOptions {
        max_nodes: cap,
        min_weight: min_weight() as i64,
        show_edge_labels: labels(),
        dark: theme() == ThemeMode::Dark,
        fit_revision: fit_graph(),
        ..Default::default()
    };
    let graph_nodes = graph.nodes.clone();
    rsx! {
        document::Title { "Map and graph · Omoide" }
        section { class:"page interop-demo",
            h1 { "Map and graph" }
            p { "Renderer checks using your library’s locations and person relationships. Location selection is a preview." }
            div { class:"interop-toolbar",
                Switch { label:"Mount renderers",checked:mounted_views(),onchange:move |value| mounted_views.set(value) }
                p { class:"interop-readout", role:"status", "{last_event}" }
            }
            Card { title:"Media locations",
                div { class:"interop-toolbar",
                    Switch {label:"Show map tiles",checked:tiles(),onchange:move |value| tiles.set(value)}
                    if !config.presentation_mode {
                        Switch {label:"Preview location editing",checked:editing(),onchange:move |value| editing.set(value)}
                    }
                    Button {onclick:move |_| fit_map += 1,disabled:points.is_empty(),"Fit locations"}
                    Button {onclick:move |_| locations.restart(),"Reload locations"}
                }
                if locations.pending() { p {role:"status","Loading locations…"} }
                if let Some(Err(error)) = locations() { p {role:"alert","Locations: {error}"} }
                p {class:"interop-readout", "Locations loaded: {points.len()}"}
                if let Some(bounds) = viewport() { p {class:"interop-readout", "Zoom: {bounds.zoom:.0} · View: {bounds.south:.3}, {bounds.west:.3} to {bounds.north:.3}, {bounds.east:.3}"} }
                if let Some(point) = selection() { p {class:"interop-readout","Selected location: {point.latitude:.5}, {point.longitude:.5}"} }
                if mounted_views() {
                    LeafletMap {locations:points,options:map_options,onevent:move |event| match event {
                        RendererEvent::View{north,south,east,west,zoom} => {
                            let next=Some(Viewport{north,south,east,west,zoom});
                            if viewport()!=next {viewport.set(next);}
                        },
                        RendererEvent::MapClick{latitude,longitude} | RendererEvent::MarkerDrag{latitude,longitude} => {
                            selection.set(Some(Coordinate{latitude,longitude}));
                            last_event.set("Location selected in Rust".into());
                        },
                        RendererEvent::MediaClick{id} => last_event.set(format!("Media selected: {id}")),
                        _ => {}
                    }}
                }
                p {class:"interop-readout","Use arrow keys to pan and +/− to zoom. Activate a cluster to zoom into its bounds."}
            }
            if config.enable_people {
                Card {title:"Person relationships",
                    div {class:"interop-toolbar",
                        TextField {id:"interop-person",label:"Person ID",value:person(),kind:"number",oninput:move |value| person.set(value)}
                        Select {id:"interop-depth",label:"Generations",value:depth().to_string(),options:(1..=5).map(|d|Choice::new(d.to_string(),d.to_string())).collect(),onchange:move |value:String| if let Ok(value)=value.parse(){depth.set(value)}}
                        Switch {label:"Show edge weights",checked:labels(),onchange:move |value|labels.set(value)}
                        Slider {id:"interop-weight",label:"Minimum shared photos",value:min_weight(),min:1.0,max:20.0,oninput:move |value|min_weight.set(value)}
                        Button {onclick:move |_|fit_graph += 1,"Reset graph view"}
                        Button {onclick:move |_|relationships.restart(),"Reload relationships"}
                    }
                    if relationships.pending() {p {role:"status","Loading relationships…"}}
                    if let Some(Err(error))=relationships() {p {role:"alert","Relationships: {error}"}}
                    if graph.nodes.is_empty() && !relationships.pending() {p {"No relationships to display. Enter a person ID from your library."}}
                    p {class:"interop-readout","Graph loaded: {graph.nodes.len()} people · {graph.edges.len()} relationships · Limit: {cap}"}
                    if mounted_views() {
                        RelationshipCanvas {graph,options:graph_options,onevent:move |event|if let RendererEvent::PersonClick{id}=event{last_event.set(format!("Person selected: {id}"));}}
                    }
                    ul {class:"interop-people",aria_label:"People in graph",
                        for node in graph_nodes.into_iter().take(cap) {
                            li {key:"{node.id}",Link {to:Route::PersonDetail{id:node.id.to_string()},{node.name.unwrap_or_else(||format!("Person {}",node.id))}}}
                        }
                    }
                }
            }
        }
    }
}
