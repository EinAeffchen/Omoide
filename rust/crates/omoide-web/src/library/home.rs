use super::{
    grid::{CursorMediaGrid, MediaCard},
    model::{WIDGETS, merge_widgets},
    preference, save_preference, scroll_to, use_library_store,
};
use crate::{
    api::{ApiClient, ApiError, RequestAbort, library::LibraryQuery},
    config::RuntimeConfig,
    routes::{Route, RouteQuery},
    ui::{Button, ButtonVariant, Choice, Select},
};
use dioxus::prelude::*;
use omoide_types::{AlbumRead, LibraryStats, MediaPreview, MemoryGroup};

#[component]
pub fn HomePage(params: RouteQuery) -> Element {
    let api = use_context::<ApiClient>();
    let config = use_context::<RuntimeConfig>();
    let widgets = use_resource(move || async move {
        let abort = RequestAbort::new();
        let saved = if config.presentation_mode {
            vec![]
        } else {
            api.home_settings(abort.signal())
                .await
                .map(|c| c.general.home_widgets)
                .unwrap_or_default()
        };
        merge_widgets(
            &saved,
            preference("home_widgets_v1").as_deref(),
            preference("otd_enabled").as_deref(),
        )
    });
    rsx! {document::Title{"Home · Omoide"}section{class:"page library-page home-page",h1{"Your library"}
        if let Some(widgets)=widgets(){for widget in widgets.into_iter().filter(|w|w.enabled){
            if widget.id=="recent_media"{RecentMedia{key:"{widget.id}",params:params.clone()}}
            else if WIDGETS.contains(&widget.id.as_str()){HomeWidget{key:"{widget.id}",kind:widget.id}}
        }}else{p{role:"status","Loading your library…"}}
        Button{variant:ButtonVariant::Quiet,onclick:move |_|scroll_to(0.0),"Back to top"}
    }}
}

#[component]
fn RecentMedia(params: RouteQuery) -> Element {
    let api = use_context::<ApiClient>();
    let nav = use_navigator();
    let mut folder_reload = use_signal(|| 0_u32);
    let view = params.get("view") == Some("folders");
    let sort = if params.get("sort") == Some("latest") {
        "latest"
    } else {
        "newest"
    };
    let spec = LibraryQuery {
        collection: "media".into(),
        sort: sort.into(),
        folder: view.then(|| params.get("folder").unwrap_or("").to_owned()),
        camera_make: params.get("cam_make").map(str::to_owned),
        camera_model: params.get("cam_model").map(str::to_owned),
    };
    let mut folders = use_resource(use_reactive((&params,), move |(params,)| {
        let _ = folder_reload();
        async move {
            if params.get("view") == Some("folders") {
                let abort = RequestAbort::new();
                api.media_folders(params.get("folder"), abort.signal())
                    .await
                    .map(Some)
            } else {
                Ok(None)
            }
        }
    }));
    let mut cameras = use_resource(move || async move {
        let abort = RequestAbort::new();
        api.cameras(abort.signal()).await
    });
    let camera_items = cameras().and_then(Result::ok).unwrap_or_default();
    let selected_camera = camera_items
        .iter()
        .position(|c| {
            c.make.as_deref() == params.get("cam_make")
                && c.model.as_deref() == params.get("cam_model")
        })
        .map(|i| (i + 1).to_string())
        .unwrap_or_else(|| "0".into());
    let camera_choices = std::iter::once(Choice::new("0", "All cameras"))
        .chain(camera_items.iter().enumerate().map(|(i, c)| {
            Choice::new(
                (i + 1).to_string(),
                format!(
                    "{} {} ({})",
                    c.make.as_deref().unwrap_or(""),
                    c.model.as_deref().unwrap_or(""),
                    c.count
                ),
            )
        }))
        .collect();
    let mode_params = params.clone();
    let sort_params = params.clone();
    let camera_params = params.clone();
    let root_params = params.clone();
    let listing = folders().and_then(Result::ok).flatten();
    let folder_params = params.clone();
    let up_params = params.clone();
    rsx! {section{class:"recent-media",aria_label:"Recent Media",h2{"Recent Media"}
        div{class:"library-toolbar",
            Select{id:"home-view",label:"View mode",value:if view{"folders"}else{"grid"},options:vec![Choice::new("grid","Grid"),Choice::new("folders","Folders")],onchange:move |value:String|{
                let params=mode_params.updated(&[("view",(value=="folders").then_some(value.clone())),("folder",if value=="grid"{None}else{mode_params.get("folder").map(str::to_owned)})]);nav.push(Route::Home{params});
            }}
            Select{id:"home-sort",label:"Sort by",value:sort,options:vec![Choice::new("newest","Newest first"),Choice::new("latest","Recently added")],onchange:move |value:String|{nav.push(Route::Home{params:sort_params.updated(&[("sort",Some(value))])});}}
            Select{id:"home-camera",label:"Camera",value:selected_camera,options:camera_choices,onchange:move |value:String|{
                let camera=value.parse::<usize>().ok().and_then(|i|i.checked_sub(1)).and_then(|i|camera_items.get(i));
                nav.push(Route::Home{params:camera_params.updated(&[("cam_make",camera.and_then(|c|c.make.clone())),("cam_model",camera.and_then(|c|c.model.clone()))])});
            }}
        }
        if let Some(Err(error))=cameras(){p{role:"alert","Could not load cameras: {error}"}Button{onclick:move |_|cameras.restart(),"Retry cameras"}}
        if view{
            nav{class:"folder-breadcrumbs",aria_label:"Folder breadcrumb",
                Link{to:Route::Home{params:root_params.updated(&[("folder",None)])},"All media"}
                if let Some(data)=listing.clone(){for crumb in data.breadcrumbs{span{" / "}Link{to:Route::Home{params:folder_params.updated(&[("folder",crumb.path.clone())])},"{crumb.name}"}}}
            }
            if let Some(data)=listing.clone(){
                div{class:"library-toolbar",Button{variant:ButtonVariant::Quiet,disabled:data.current_path.is_none(),onclick:move |_|{nav.push(Route::Home{params:up_params.updated(&[("folder",data.parent_path.clone())])});},"Up one level"}
                    Button{variant:ButtonVariant::Quiet,onclick:move |_|{folder_reload+=1;},"Refresh folders"}}
                div{class:"folder-grid",for folder in data.folders{
                    Link{class:"folder-card",to:Route::Home{params:params.updated(&[("folder",Some(folder.path.clone()))])},
                        div{class:"folder-preview",for preview in folder.previews{img{src:crate::interop::thumbnail_url(preview.thumbnail_path.as_deref().unwrap_or(&format!("{}.jpg",preview.id))),alt:preview.filename,loading:"lazy"}}}
                        strong{"{folder.name}"}span{"{folder.media_count} items · {folder.subfolder_count} subfolders"}
                    }
                }}
                p{class:"library-muted","{data.direct_media_count} items directly in this folder"}
            }
            if folders.pending(){p{role:"status","Loading folders…"}}
            if let Some(Err(error))=folders(){p{role:"alert","{error}"}Button{onclick:move |_|folders.restart(),"Retry folders"}}
        }
        for (key,spec) in [(spec.key(),spec)]{CursorMediaGrid{key:"{key}",spec}}
    }}
}

#[derive(Clone, PartialEq)]
enum WidgetData {
    Media {
        title: String,
        items: Vec<MediaPreview>,
        target: Route,
    },
    Albums(Vec<AlbumRead>),
    Statistics(LibraryStats),
    Memories(Vec<MemoryGroup>),
}
#[component]
fn HomeWidget(kind: String) -> Element {
    let api = use_context::<ApiClient>();
    let store = use_library_store();
    let mut collapsed = use_signal(|| preference("otd_collapsed").as_deref() == Some("true"));
    let label = match kind.as_str() {
        "on_this_day" => "On this day",
        "favorites_strip" => "Favorites",
        "highlights_strip" => "Highlights",
        "albums_preview" => "Albums",
        _ => "Statistics",
    };
    let query_kind = kind.clone();
    let mut data = use_resource(move || {
        if query_kind == "favorites_strip" {
            let _ = (store.favorite_version)();
        }
        if query_kind == "albums_preview" {
            let _ = (store.album_version)();
        }
        let kind = query_kind.clone();
        async move {
            let abort = RequestAbort::new();
            let signal = abort.signal();
            let result: Result<WidgetData, ApiError> =
                match kind.as_str() {
                    "on_this_day" => api.memories(signal).await.map(WidgetData::Memories),
                    "favorites_strip" => api
                        .library_page(
                            &LibraryQuery {
                                collection: "favorites".into(),
                                sort: "newest".into(),
                                ..Default::default()
                            },
                            None,
                            signal,
                        )
                        .await
                        .map(|p| WidgetData::Media {
                            title: "Favorites".into(),
                            items: p.items,
                            target: Route::Favorites {
                                params: RouteQuery::default(),
                            },
                        }),
                    "highlights_strip" => match api.highlight_years(signal.clone()).await {
                        Ok(years) => {
                            let year = years.first().map(|y| y.year);
                            match year {
                                Some(year) => api.highlights(year, signal).await.map(|items| {
                                    WidgetData::Media {
                                        title: format!("Highlights of {year}"),
                                        items,
                                        target: Route::Highlights {},
                                    }
                                }),
                                None => Ok(WidgetData::Media {
                                    title: "Highlights".into(),
                                    items: vec![],
                                    target: Route::Highlights {},
                                }),
                            }
                        }
                        Err(e) => Err(e),
                    },
                    "albums_preview" => api.albums(signal).await.map(WidgetData::Albums),
                    _ => api.library_stats(signal).await.map(WidgetData::Statistics),
                };
            result
        }
    });
    let value = data();
    let empty = matches!(&value,Some(Ok(WidgetData::Media{items,..})) if items.is_empty())
        || matches!(&value,Some(Ok(WidgetData::Albums(items))) if items.is_empty())
        || matches!(&value,Some(Ok(WidgetData::Memories(items))) if items.is_empty());
    if empty {
        return rsx! {};
    }
    rsx! {section{class:"home-widget",aria_label:label,
        if data.pending(){p{role:"status","Loading {label}…"}}
        if let Some(Err(error))=value.clone(){h2{"{label}"}p{role:"alert","{error}"}Button{onclick:move |_|data.restart(),"Retry {label}"}}
        if let Some(Ok(value))=value{match value{
            WidgetData::Media{title,items,target}=>rsx!{div{class:"widget-heading",h2{"{title}"}Link{to:target,"View all"}}div{class:"media-strip",for media in items{MediaCard{key:"{media.id}",media}}}},
            WidgetData::Albums(albums)=>rsx!{div{class:"widget-heading",h2{"Albums"}Link{to:Route::Albums{},"View all"}}div{class:"album-strip",for album in albums{Link{class:"album-preview",to:Route::AlbumDetail{id:album.id.to_string()},
                if let Some(thumb)=album.cover_thumbnail{img{src:crate::interop::thumbnail_url(&thumb),alt:album.name.clone(),loading:"lazy"}}else{div{class:"album-placeholder","▣"}}
                strong{"{album.name}"}span{"{album.media_count} items"}
            }}}},
            WidgetData::Statistics(stats)=>rsx!{div{class:"widget-heading",h2{"Statistics"}Link{to:Route::Statistics{},"View all"}}div{class:"stat-tiles",for (label,value) in [
                ("Photos",stats.totals.images.to_string()),("Videos",stats.totals.videos.to_string()),("Favorites",stats.totals.favorites.to_string()),("Storage",format_bytes(stats.totals.size_bytes)),("People",stats.totals.persons.to_string())
            ]{div{strong{"{value}"}span{"{label}"}}}}},
            WidgetData::Memories(groups)=>rsx!{div{class:"widget-heading",h2{"On this day"}Button{variant:ButtonVariant::Quiet,onclick:move |_|{let next=!collapsed();collapsed.set(next);save_preference("otd_collapsed",if next{"true"}else{"false"});},if collapsed(){"Expand memories"}else{"Minimize memories"}}}
                if !collapsed(){div{class:"memories-groups",for group in groups{section{h3{"{group.year} · {current_year()-group.year} years ago"}div{class:"media-strip",for media in group.items{MediaCard{key:"{media.id}",media}}}}}}}
            },
        }}
    }}
}
fn format_bytes(size: i64) -> String {
    let mut value = size.max(0) as f64;
    let units = ["B", "KB", "MB", "GB", "TB"];
    let mut index = 0;
    while value >= 1024.0 && index < units.len() - 1 {
        value /= 1024.0;
        index += 1;
    }
    format!("{value:.1} {}", units[index])
}
fn current_year() -> i64 {
    #[cfg(target_arch = "wasm32")]
    {
        js_sys::Date::new_0().get_full_year() as i64
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        0
    }
}
