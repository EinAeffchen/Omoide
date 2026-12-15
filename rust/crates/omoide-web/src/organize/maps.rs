use super::ReadStatus;
use crate::{
    api::{ApiClient, Method, Query, RequestAbort},
    config::RuntimeConfig,
    data::{use_paged, use_read},
    interop::{
        RendererEvent,
        leaflet::{Coordinate, LeafletMap, MapOptions, Viewport},
        thumbnail_url,
    },
    library::{MediaNavigation, use_library_store},
    routes::{Route, RouteQuery},
    ui::{
        Autocomplete, AutocompleteSelection, Button, ButtonVariant, Choice, InfiniteList, Select,
    },
};
use dioxus::prelude::*;
use omoide_types::{MissingGeoFolders, MissingGeoMedia, WriteStatus};
use serde::Deserialize;
use serde_json::json;

fn focus(params: &RouteQuery) -> Option<(Coordinate, f64)> {
    let coordinate = Coordinate {
        latitude: params.get("lat")?.parse().ok()?,
        longitude: params.get("lng")?.parse().ok()?,
    };
    coordinate.is_valid().then(|| {
        (
            coordinate,
            params
                .get("zoom")
                .and_then(|v| v.parse::<f64>().ok())
                .filter(|v| v.is_finite())
                .unwrap_or(15.0)
                .clamp(2.0, 19.0),
        )
    })
}
#[component]
pub fn MapPage(params: RouteQuery) -> Element {
    let api = use_context::<ApiClient>();
    let nav = use_navigator();
    let mut library = use_library_store();
    let mut bounds = use_signal(|| None::<Viewport>);
    let mut data = use_resource(move || {
        let bounds = bounds();
        async move {
            let abort = RequestAbort::new();
            api.media_locations(bounds, abort.signal()).await
        }
    });
    let points = data().and_then(Result::ok).unwrap_or_default();
    let default = MapOptions::default();
    let (center, zoom) = focus(&params).unwrap_or((default.center, default.zoom));
    rsx! {document::Title{{crate::i18n::t("Map · Omoide")}}section{class:"page map-page",h1{{crate::i18n::t("Map")}}
        ReadStatus{loading:data.pending(),error:data().and_then(Result::err).map(|e|e.message),onretry:move |_|data.restart()}
        LeafletMap{locations:points.clone(),options:MapOptions{center,zoom,..Default::default()},onevent:move |event|match event{RendererEvent::View{north,south,east,west,zoom}=>bounds.set(Some(Viewport{north,south,east,west,zoom})),RendererEvent::MediaClick{id}=>{library.navigation.set(MediaNavigation{key:"map".into(),ids:points.iter().map(|p|p.id).collect(),return_to:Route::Map{params:params.clone()}.to_string()});nav.push(Route::MediaDetail{id:id.to_string(),params:RouteQuery::default()});},_=>{}}}
    }}
}
#[derive(Clone, Deserialize)]
struct PlaceResult {
    display_name: String,
    lat: String,
    lon: String,
    #[serde(default)]
    boundingbox: Option<Vec<String>>,
}
#[component]
pub fn MapEditorPage(params: RouteQuery) -> Element {
    let config = use_context::<RuntimeConfig>();
    if config.presentation_mode {
        return rsx! {section{class:"page",h1{{crate::i18n::t("Read-only mode")}}}};
    }
    rsx! {MapEditor{params}}
}
#[component]
fn MapEditor(params: RouteQuery) -> Element {
    let api = use_context::<ApiClient>();
    let nav = use_navigator();
    let folder = params.get("folder").map(str::to_owned);
    let sort = params
        .get("sort")
        .filter(|v| ["latest", "newest", "oldest", "path"].contains(v))
        .unwrap_or("latest")
        .to_owned();
    let mut folders =
        use_read::<MissingGeoFolders>("/api/media/missing-geo/folders".into(), Query::default(), 0);
    let pager = use_paged::<MissingGeoMedia>(
        "/api/media/missing-geo".into(),
        Query::default()
            .push("sort", &sort)
            .optional("folder", folder.clone()),
        0,
    );
    let state = (pager.state)();
    let mut selected = use_signal(|| None::<MissingGeoMedia>);
    // More photos that get the same location (Ctrl-click, U7).
    let mut extra = use_signal(Vec::<MissingGeoMedia>::new);
    let mut place_name = use_signal(|| None::<String>);
    let mut position = use_signal(|| None::<Coordinate>);
    // Existing locations in view, drawn differently from the new pin.
    let mut view = use_signal(|| None::<Viewport>);
    let located = use_resource(move || {
        let bounds = view();
        async move {
            let Some(bounds) = bounds else {
                return Ok(vec![]);
            };
            let abort = RequestAbort::new();
            api.media_locations(Some(bounds), abort.signal()).await
        }
    });
    let existing = located().and_then(Result::ok).unwrap_or_default();
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let mut notice = use_signal(String::new);
    use_effect(use_reactive((&params,), move |(_,)| {
        selected.set(None);
        extra.set(vec![]);
        position.set(None);
    }));
    let is_chosen = move |media: &MissingGeoMedia| {
        selected.read().as_ref().is_some_and(|m| m.id == media.id)
            || extra.read().iter().any(|m| m.id == media.id)
    };
    let writable = selected
        .read()
        .iter()
        .chain(extra.read().iter())
        .filter(|m| m.write_block_reason.is_none())
        .count();
    let mut search = use_signal(String::new);
    let mut map_bounds = use_signal(|| None::<Viewport>);
    let results = use_resource(move || {
        let text = search();
        async move {
            if text.trim().chars().count() < 3 {
                return Ok(vec![]);
            }
            let abort = RequestAbort::new();
            #[cfg(target_arch = "wasm32")]
            gloo_timers::future::TimeoutFuture::new(500).await;
            let url = Query::default()
                .push("format", "json")
                .push("q", text.trim())
                .append_to("https://nominatim.openstreetmap.org/search");
            let response = gloo_net::http::Request::get(&url)
                .abort_signal(abort.signal().as_ref())
                .send()
                .await
                .map_err(|e| e.to_string())?;
            if !response.ok() {
                return Err(crate::i18n::tr(
                    "Location search failed (HTTP {0}).",
                    &[("0", format!("{:}", response.status()))],
                ));
            }
            response
                .json::<Vec<PlaceResult>>()
                .await
                .map_err(|e| e.to_string())
        }
    });
    let places = results().and_then(Result::ok).unwrap_or_default();
    let options = places
        .iter()
        .enumerate()
        .map(|(i, p)| Choice::new(i.to_string(), &p.display_name))
        .collect();
    let folder_data = folders().and_then(Result::ok);
    let selected_folder = folder_data
        .as_ref()
        .and_then(|v| v.folders.iter().find(|f| Some(&f.path) == folder.as_ref()));
    let mut folder_options = vec![Choice::new("", crate::i18n::text("All folders"))];
    if let Some(data) = &folder_data {
        folder_options.extend(data.folders.iter().map(|f| {
            Choice::new(
                &f.path,
                format!(
                    "{}{} · {}{}",
                    "  ".repeat(f.depth.clamp(0, 20) as usize),
                    f.name,
                    f.media_count,
                    if f.write_status == Some(WriteStatus::Blocked) {
                        " · Write-protected"
                    } else if f.write_status == Some(WriteStatus::Mixed) {
                        " · Partly write-protected"
                    } else {
                        ""
                    }
                ),
            )
        }));
    }
    let folder_params = params.clone();
    let sort_params = params.clone();
    let save = use_callback(move |_| {
        if *busy.peek() {
            return;
        }
        let (Some(media), Some(coordinate)) = (selected.peek().clone(), *position.peek()) else {
            return;
        };
        let targets = std::iter::once(media)
            .chain(extra.peek().iter().cloned())
            .filter(|m| m.write_block_reason.is_none())
            .collect::<Vec<_>>();
        if !coordinate.is_valid() || targets.is_empty() {
            return;
        }
        busy.set(true);
        error.set(None);
        notice.set(String::new());
        spawn(async move {
            let mut saved = vec![];
            let mut failure = None;
            for media in &targets {
                match api
                    .action(
                        Method::Patch,
                        &format!("/api/media/{}/geolocation", media.id),
                        Some(json!({"latitude":coordinate.latitude,"longitude":coordinate.longitude})),
                    )
                    .await
                {
                    Ok(_) => saved.push(media.id),
                    Err(e) => {
                        failure = Some(if targets.len() == 1 {
                            e.message
                        } else {
                            format!("{}: {}", media.filename, e.message)
                        });
                        break;
                    }
                }
            }
            busy.set(false);
            let mut state = pager.state;
            state.write().items.retain(|m| !saved.contains(&m.id));
            if !saved.is_empty() {
                folders.restart();
                notice.set(if saved.len() == 1 {
                    crate::i18n::text("Location saved.").into()
                } else {
                    crate::i18n::tr(
                        "Location saved for {0} photos.",
                        &[("0", format!("{:}", saved.len()))],
                    )
                });
            }
            match failure {
                None => {
                    selected.set(None);
                    extra.set(vec![]);
                    position.set(None);
                    place_name.set(None);
                }
                Some(message) => {
                    extra.write().retain(|m| !saved.contains(&m.id));
                    if selected
                        .peek()
                        .as_ref()
                        .is_some_and(|m| saved.contains(&m.id))
                    {
                        let next = extra.write().pop();
                        selected.set(next);
                    }
                    error.set(Some(message));
                }
            }
        });
    });
    let empty = state.items.is_empty();
    rsx! {document::Title{{crate::i18n::t("Add locations · Omoide")}}section{class:"page geotagger-page",h1{{crate::i18n::t("Add locations")}}
        div{class:"geotagger-layout",aside{class:"geotagger-sidebar",aria_label:crate::i18n::t("Un-located media"),h2{{crate::i18n::t("Photos without a location")}}
            Autocomplete{id:"location-search",label:crate::i18n::t("Search for a location"),value:search(),options,loading:results.pending(),disabled:busy(),oninput:move |v|search.set(v),onselect:move |selection|{if let AutocompleteSelection::Existing(value)=selection && let Some(place)=value.parse::<usize>().ok().and_then(|i|places.get(i)) && let (Ok(lat),Ok(lon))=(place.lat.parse::<f64>(),place.lon.parse::<f64>()){
                let c=Coordinate{latitude:lat,longitude:lon};if !c.is_valid(){return;}
                let fallback=Viewport{north:(lat+0.1).min(90.0),south:(lat-0.1).max(-90.0),east:(lon+0.1).min(180.0),west:(lon-0.1).max(-180.0),zoom:12.0};
                let value=place.boundingbox.as_ref().and_then(|v|{if v.len()!=4{return None;}let values=v.iter().map(|v|v.parse::<f64>()).collect::<Result<Vec<_>,_>>().ok()?;let b=Viewport{south:values[0],north:values[1],west:values[2],east:values[3],zoom:12.0};valid_bounds(b).then_some(b)}).unwrap_or(fallback);map_bounds.set(Some(value));if selected.peek().is_some(){position.set(Some(c));place_name.set(Some(place.display_name.clone()));}
            }}}
            if let Some(Err(e))=results(){p{role:"alert","{e}"}}
            Select{id:"geo-folder",label:crate::i18n::t("Folder"),value:folder.clone().unwrap_or_default(),options:folder_options,disabled:busy(),onchange:move |value:String|{nav.replace(Route::MapEditor{params:folder_params.updated(&[("folder",(!value.is_empty()).then_some(value))])});}}
            Select{id:"geo-sort",label:crate::i18n::t("Order"),value:sort,options:vec![Choice::new("latest",crate::i18n::t("Recently added")),Choice::new("newest",crate::i18n::t("Taken, newest first")),Choice::new("oldest",crate::i18n::t("Taken, oldest first")),Choice::new("path",crate::i18n::t("Folder & file name"))],disabled:busy(),onchange:move |value|{nav.replace(Route::MapEditor{params:sort_params.updated(&[("sort",Some(value))])});}}
            ReadStatus{loading:folders.pending(),error:folders().and_then(Result::err).map(|e|e.message),onretry:move |_|folders.restart()}
            if let Some(f)=selected_folder && let Some(reason)=&f.write_block_reason{p{role:"status",{crate::i18n::tr("{0} Turn off Write Locations into Files in Configuration to store locations only in Omoide.", &[("0", reason.to_string())])}}}
            if let Some(data)=&folder_data && folder.is_none(){p{{crate::i18n::tr("{0} write-protected folders, marked in the list", &[("0", format!("{:}", data.folders.iter().filter(|f|f.write_status==Some(WriteStatus::Blocked)).count()))])}}}
            InfiniteList{item_count:state.items.len(),has_more:pager.has_more(),loading:state.loading,error:state.error,cursor_key:pager.cursor_key(),onloadmore:move |_|pager.more(),div{class:"geo-media-grid",for media in state.items{button{key:"{media.id}",r#type:"button",class:if is_chosen(&media){"geo-media selected"}else{"geo-media"},aria_pressed:is_chosen(&media).to_string(),disabled:busy(),aria_label:crate::i18n::tr("Select location for {0}", &[("0", media.filename.to_string())]),title:media.write_block_reason.clone().unwrap_or_else(||crate::i18n::tr("{0} (Ctrl-click to add more photos)", &[("0", media.path.to_string())])),onclick:{let media=media.clone();move |e:MouseEvent|{
                // Ctrl/Cmd/Shift-click adds photos to the same location (U7).
                let add=e.modifiers().ctrl() || e.modifiers().meta() || e.modifiers().shift();
                if add && selected.peek().is_some(){if selected.peek().as_ref().is_some_and(|m|m.id==media.id){return;}let mut list=extra.write();if let Some(i)=list.iter().position(|m|m.id==media.id){list.remove(i);}else{list.push(media.clone());}}
                else{selected.set(Some(media.clone()));extra.set(vec![]);position.set(None);place_name.set(None);}
                error.set(None);}},img{src:thumbnail_url(media.thumbnail_path.as_deref().unwrap_or(&format!("{}.jpg",media.id))),alt:media.filename.clone(),loading:"lazy"}if media.write_block_reason.is_some(){span{{crate::i18n::t("Write-protected")}}}}}}}
            if state.initialized && empty{p{{crate::i18n::t("No un-located media left.")}}}
        }
        div{class:"geotagger-map",
            LeafletMap{locations:existing.clone(),options:MapOptions{editable:selected().is_some() && !busy(),selection:position(),fit_bounds:map_bounds(),..Default::default()},onevent:move |event|{match event{
                RendererEvent::View{north,south,east,west,zoom}=>view.set(Some(Viewport{north,south,east,west,zoom})),
                RendererEvent::MapClick{latitude,longitude}|RendererEvent::MarkerDrag{latitude,longitude} if !*busy.peek() && selected.peek().is_some()=>{let c=Coordinate{latitude,longitude};if c.is_valid(){position.set(Some(c));place_name.set(None);}},
                _=>{}}}}
            div{class:"geo-legend",span{class:"geo-legend-existing",aria_hidden:"true"}span{{crate::i18n::t("Photos that have a location")}}span{class:"geo-legend-pin",aria_hidden:"true"}span{{crate::i18n::t("New location")}}}
            section{class:"geo-confirm",aria_label:crate::i18n::t("Location confirmation"),
                if let Some(media)=selected(){
                    div{class:"geo-confirm-what",
                        strong{"{media.filename}"}
                        if !extra.read().is_empty(){span{{crate::i18n::tr(" + {0} more", &[("0", format!("{:}", extra.read().len()))])}}}
                        if let Some(reason)=media.write_block_reason.clone(){p{role:"alert","{reason}"}}
                    }
                    if let Some(c)=position(){
                        p{class:"geo-coordinate",if let Some(name)=place_name(){strong{"{name}"}br{}}"{coordinate_label(c)}"}
                        p{class:"assign-hint",{crate::i18n::t("Drag the pin to fine-tune; its tip marks the exact spot.")}}
                    }else{p{class:"assign-hint",{crate::i18n::t("Click the map where this was taken, or search for a place. Ctrl-click more photos to give them the same location.")}}}
                    div{class:"geo-confirm-actions",
                        Button{loading:busy(),disabled:position().is_none() || writable==0,onclick:move |_|save.call(()),if writable<=1{{crate::i18n::t("Save location")}}else{{crate::i18n::tr("Save location for {0} photos", &[("0", format!("{:}", writable))])}}}
                        Button{variant:ButtonVariant::Quiet,disabled:busy(),onclick:move |_|{position.set(None);selected.set(None);extra.set(vec![]);place_name.set(None);},{crate::i18n::t("Cancel")}}
                    }
                }else{p{class:"assign-hint",{crate::i18n::t("Choose a photo on the left to place it on the map.")}}}
            }
            if let Some(error)=error(){p{role:"alert","{error}"}}if !notice().is_empty(){p{role:"status","{notice}"}}
        }}
    }}
}
/// "35.68950° N, 139.69171° E"
fn coordinate_label(c: Coordinate) -> String {
    format!(
        "{:.5}° {}, {:.5}° {}",
        c.latitude.abs(),
        if c.latitude >= 0.0 { 'N' } else { 'S' },
        c.longitude.abs(),
        if c.longitude >= 0.0 { 'E' } else { 'W' }
    )
}
fn valid_bounds(b: Viewport) -> bool {
    Coordinate {
        latitude: b.north,
        longitude: b.east,
    }
    .is_valid()
        && Coordinate {
            latitude: b.south,
            longitude: b.west,
        }
        .is_valid()
        && b.north >= b.south
        && b.east >= b.west
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn map_bookmarks_reject_invalid_coordinates_and_clamp_zoom() {
        assert!(focus(&RouteQuery::from("lat=NaN&lng=1")).is_none());
        assert!(focus(&RouteQuery::from("lat=91&lng=1")).is_none());
        let (c, z) = focus(&RouteQuery::from("lat=0&lng=0&zoom=99")).unwrap();
        assert_eq!(c.latitude, 0.0);
        assert_eq!(z, 19.0);
        assert!(!valid_bounds(Viewport {
            north: 1.,
            south: 2.,
            east: 3.,
            west: 0.,
            zoom: 2.
        }));
    }
}
