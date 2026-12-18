use super::{
    MediaNavigation, model::duration_label, preference, save_preference, scroll_to, scroll_y,
    use_library_store,
};
use crate::{
    api::{ApiClient, RequestAbort, library::LibraryQuery},
    config::RuntimeConfig,
    routes::{Route, RouteQuery},
    tasks::use_task_events,
    ui::{
        Button, ButtonVariant, Choice, Icon, IconKind, InfiniteList, Select, Skeleton, Tone,
        use_toasts,
    },
};
use dioxus::prelude::*;
use omoide_types::MediaPreview;
use std::rc::Rc;

pub fn thumb(media: &MediaPreview) -> String {
    crate::interop::thumbnail_url(
        media
            .thumbnail_path
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&format!("{}.jpg", media.id)),
    )
}
pub fn original(path: &str) -> String {
    crate::interop::thumbnail_url(path).replacen("/thumbnails/", "/originals/", 1)
}

pub(crate) const LIBRARY_SORTS: [(&str, &str); 13] = [
    ("newest", "Newest first"),
    ("oldest", "Oldest first"),
    ("latest", "Recently added"),
    ("imported_asc", "First added"),
    ("name_asc", "Filename (A-Z)"),
    ("name_desc", "Filename (Z-A)"),
    ("resolution_desc", "Highest resolution"),
    ("resolution_asc", "Lowest resolution"),
    ("size_desc", "Largest files"),
    ("size_asc", "Smallest files"),
    ("views_desc", "Most viewed"),
    ("duration_desc", "Longest first"),
    ("duration_asc", "Shortest first"),
];
pub(crate) const FILTER_KEYS: [&str; 13] = [
    "camera_make",
    "camera_model",
    "min_bytes",
    "max_bytes",
    "format",
    "media_type",
    "min_pixels",
    "max_pixels",
    "min_duration",
    "max_duration",
    "orientation",
    "favorite",
    "filename",
];

#[component]
pub fn MediaListPage(collection: String, params: RouteQuery) -> Element {
    let config = use_context::<RuntimeConfig>();
    let mut expanded = use_signal(|| false);
    let title = match collection.as_str() {
        "images" => crate::i18n::text("Images"),
        "videos" => crate::i18n::text("Videos"),
        _ => crate::i18n::text("Favorites"),
    };
    let sorts = LIBRARY_SORTS
        .into_iter()
        .filter(|(key, _)| collection != "images" || !key.starts_with("duration"))
        .collect::<Vec<_>>();
    let valid = |s: &str| sorts.iter().any(|(key, _)| *key == s);
    let sort = params
        .get("sort")
        .filter(|s| valid(s))
        .map(str::to_owned)
        .or_else(|| preference("mediaSortOrder").filter(|s| valid(s)))
        .unwrap_or_else(|| {
            if collection == "videos" {
                "latest".into()
            } else {
                "newest".into()
            }
        });
    let filters = params
        .0
        .iter()
        .filter(|(key, value)| FILTER_KEYS.contains(&key.as_str()) && !value.is_empty())
        .cloned()
        .collect::<Vec<_>>();
    let count = filters.len();
    let spec = LibraryQuery {
        collection: collection.clone(),
        sort: sort.clone(),
        filters,
        ..Default::default()
    };
    let nav = use_navigator();
    let update = use_callback(move |params: RouteQuery| {
        nav.push(match collection.as_str() {
            "images" => Route::Images { params },
            "videos" => Route::Videos { params },
            _ => Route::Favorites { params },
        });
    });
    rsx! {document::Title{{crate::i18n::tr("{0} - Omoide", &[("0", title.to_string())])}}section{class:"page library-page",h1{"{title}"}
        div{class:"library-toolbar",
            Select{id:"library-sort",label:crate::i18n::t("Sort by"),value:sort,options:sorts.into_iter().map(|(k,v)|Choice::new(k,crate::i18n::t(v))).collect(),onchange:{let params=params.clone();move |value:String|{
                save_preference("mediaSortOrder",&value);update.call(params.updated(&[("sort",Some(value))]));
            }}}
            button{r#type:"button",class:"ui-button secondary",aria_expanded:expanded().to_string(),aria_controls:"library-filters",onclick:move |_|expanded.toggle(),{crate::i18n::tr("Filters ({0})", &[("0", format!("{:}", count))])} span{class:if expanded(){"filter-chevron expanded"}else{"filter-chevron"},crate::ui::Icon{kind:crate::ui::IconKind::ChevronRight}}}
            if !config.presentation_mode{super::SelectionControls{}}
            super::DensityToggle{}
        }
        div{id:"library-filters",hidden:!expanded(),
            for key in [params.updated(&[("sort", None)])] {
                MediaFilters{key:"{key}",params:params.clone(),video:title!=crate::i18n::text("Images"),mixed:title==crate::i18n::text("Favorites"),favorites:title==crate::i18n::text("Favorites"),onapply:move |p|update.call(p)}
            }
        }
        for (key,spec) in [(spec.key(),spec)]{CursorMediaGrid{key:"{key}",spec}}
    }}
}

#[component]
pub(crate) fn MediaFilters(
    params: RouteQuery,
    video: bool,
    favorites: bool,
    #[props(default)] mixed: bool,
    #[props(default)] onclear: EventHandler<()>,
    onapply: EventHandler<RouteQuery>,
) -> Element {
    let mut min_pixels = use_signal(|| {
        params
            .get("min_pixels")
            .and_then(|v| v.parse::<f64>().ok())
            .map(|v| (v / 1_000_000.0).to_string())
            .unwrap_or_default()
    });
    let mut max_pixels = use_signal(|| {
        params
            .get("max_pixels")
            .and_then(|v| v.parse::<f64>().ok())
            .map(|v| (v / 1_000_000.0).to_string())
            .unwrap_or_default()
    });
    let mut min_duration = use_signal(|| params.get("min_duration").unwrap_or_default().to_owned());
    let mut max_duration = use_signal(|| params.get("max_duration").unwrap_or_default().to_owned());
    let mut orientation = use_signal(|| params.get("orientation").unwrap_or_default().to_owned());
    let mut favorite = use_signal(|| params.get("favorite").unwrap_or_default().to_owned());
    let mut filename = use_signal(|| params.get("filename").unwrap_or_default().to_owned());
    let mut camera_make = use_signal(|| params.get("camera_make").unwrap_or_default().to_owned());
    let mut camera_model = use_signal(|| params.get("camera_model").unwrap_or_default().to_owned());
    let mut min_bytes = use_signal(|| params.get("min_bytes").unwrap_or_default().to_owned());
    let mut max_bytes = use_signal(|| params.get("max_bytes").unwrap_or_default().to_owned());
    let mut format = use_signal(|| params.get("format").unwrap_or_default().to_owned());
    let mut media_type = use_signal(|| params.get("media_type").unwrap_or_default().to_owned());
    // Search has its own immediate type selector outside this form. Read
    // its current route value on every render, including back/forward.
    let selected_type = if mixed {
        media_type()
    } else {
        params.get("media_type").unwrap_or_default().to_owned()
    };
    let show_duration = video && selected_type != "image";
    let clear_params = params.clone();
    rsx! {form{class:"library-filter-panel",onsubmit:move |e|{
        e.prevent_default();
        let pixels = |v:String|v.parse::<f64>().ok().map(|n|(n*1_000_000.0).to_string());
        let optional = |v:String|(!v.is_empty()).then_some(v);
        onapply.call(params.updated(&[
            ("camera_make",optional(camera_make().trim().to_owned())),("camera_model",optional(camera_model().trim().to_owned())),
            ("min_bytes",optional(min_bytes())), ("max_bytes",optional(max_bytes())),
            ("format",optional(format().trim().to_owned())), ("media_type",optional(selected_type.clone())),
            ("min_pixels",pixels(min_pixels())),("max_pixels",pixels(max_pixels())),
            ("min_duration",if show_duration{optional(min_duration())}else{None}),("max_duration",if show_duration{optional(max_duration())}else{None}),
            ("orientation",optional(orientation())),("favorite",optional(favorite())),("filename",optional(filename())),
        ]));
    },
        if mixed {Select{id:"library-media-type",label:crate::i18n::t("Media type"),value:media_type(),options:vec![Choice::new("",crate::i18n::t("All media")),Choice::new("image",crate::i18n::t("Images")),Choice::new("video",crate::i18n::t("Videos"))],onchange:move |v|media_type.set(v)}}
        crate::ui::TextField{id:"camera-make",label:crate::i18n::t("Camera make contains"),value:camera_make(),placeholder:"Apple",oninput:move |v|camera_make.set(v)}
        crate::ui::TextField{id:"camera-model",label:crate::i18n::t("Camera model contains"),value:camera_model(),placeholder:"iPhone",oninput:move |v|camera_model.set(v)}
        crate::ui::TextField{id:"library-format",label:crate::i18n::t("File extensions"),value:format(),placeholder:"jpg, png, mp4",oninput:move |v|format.set(v)}
        label{class:"ui-field",{crate::i18n::t("Minimum file size (bytes)")} input{r#type:"number",min:"0",step:"1",value:min_bytes(),oninput:move |e|min_bytes.set(e.value())}}
        label{class:"ui-field",{crate::i18n::t("Maximum file size (bytes)")} input{r#type:"number",min:"0",step:"1",value:max_bytes(),oninput:move |e|max_bytes.set(e.value())}}
        label{class:"ui-field",{crate::i18n::t("Minimum resolution (MP)")} input{r#type:"number",min:"0",step:"any",value:min_pixels(),oninput:move |e|min_pixels.set(e.value())}}
        label{class:"ui-field",{crate::i18n::t("Maximum resolution (MP)")} input{r#type:"number",min:"0",step:"any",value:max_pixels(),oninput:move |e|max_pixels.set(e.value())}}
        Select{id:"library-orientation",label:crate::i18n::t("Orientation"),value:orientation(),options:vec![Choice::new("",crate::i18n::t("Any orientation")),Choice::new("landscape",crate::i18n::t("Landscape")),Choice::new("portrait",crate::i18n::t("Portrait")),Choice::new("square",crate::i18n::t("Square"))],onchange:move |v|orientation.set(v)}
        if show_duration{
            label{class:"ui-field",{crate::i18n::t("Minimum length (seconds)")} input{r#type:"number",min:"0",step:"any",value:min_duration(),oninput:move |e|min_duration.set(e.value())}}
            label{class:"ui-field",{crate::i18n::t("Maximum length (seconds)")} input{r#type:"number",min:"0",step:"any",value:max_duration(),oninput:move |e|max_duration.set(e.value())}}
        }
        if !favorites{Select{id:"library-favorite-filter",label:crate::i18n::t("Favorites"),value:favorite(),options:vec![Choice::new("",crate::i18n::t("All media")),Choice::new("true",crate::i18n::t("Favorites only")),Choice::new("false",crate::i18n::t("Non-favorites only"))],onchange:move |v|favorite.set(v)}}
        crate::ui::TextField{id:"library-filename",label:crate::i18n::t("Filename contains"),value:filename(),placeholder:crate::i18n::t("Name or extension, e.g. .jpg"),oninput:move |v|filename.set(v)}
        div{class:"library-filter-actions",Button{kind:"submit",{crate::i18n::t("Apply filters")}}Button{variant:ButtonVariant::Quiet,onclick:move |_|{
            camera_make.set(String::new()); camera_model.set(String::new());
            min_bytes.set(String::new()); max_bytes.set(String::new()); format.set(String::new()); media_type.set(String::new());
            min_pixels.set(String::new()); max_pixels.set(String::new()); min_duration.set(String::new()); max_duration.set(String::new());
            orientation.set(String::new()); favorite.set(String::new()); filename.set(String::new());
            onclear.call(());onapply.call(clear_params.updated(&FILTER_KEYS.map(|key|(key,None))));
        },{crate::i18n::t("Clear filters")}}}
        p{class:"library-filter-hint",{crate::i18n::t("Resolution is width x height in megapixels (MP); 1920 x 1080 is about 2.07 MP. Media with unknown dimensions is excluded when a resolution or orientation filter is active.")}}
    }}
}

#[component]
pub fn CursorMediaGrid(spec: LibraryQuery, #[props(default)] refresh_token: u64) -> Element {
    let api = use_context::<ApiClient>();
    let store = use_library_store();
    let events = use_task_events(true);
    let version = events.snapshot.read().version(&["scan", "process_media"]);
    let mut seen = use_signal(|| version);
    let key = spec.key();
    let prefix = spec.prefix().to_owned();
    let cache = store.cache.clone();
    let initial = cache.borrow().get(&key).cloned().unwrap_or_default();
    let mut state = use_signal(|| initial);
    let fetch = use_callback(move |reset: bool| {
        if state.peek().loading && !reset {
            return;
        }
        if reset {
            state.write().reset();
        }
        let cursor = state.peek().cursor.clone();
        let generation = state.peek().generation;
        if !reset && state.peek().initialized && cursor.is_none() {
            return;
        }
        {
            let mut data = state.write();
            data.loading = true;
            data.error = None;
        }
        let spec = spec.clone();
        spawn(async move {
            let abort = RequestAbort::new();
            let result = api
                .library_page(&spec, cursor.as_deref(), abort.signal())
                .await;
            if state.peek().generation != generation {
                return;
            }
            match result {
                Ok(page) => state.write().apply(page),
                Err(error) => {
                    let mut data = state.write();
                    data.loading = false;
                    data.error = Some(error.message);
                }
            }
        });
    });
    use_effect(move || {
        if !state.peek().initialized {
            fetch.call(false);
        } else {
            scroll_to(state.peek().scroll);
        }
    });
    let mut last_token = use_signal(|| refresh_token);
    use_effect(use_reactive((&refresh_token,), move |(token,)| {
        if *last_token.peek() != token {
            last_token.set(token);
            fetch.call(true);
        }
    }));
    let cleanup_cache = cache.clone();
    let cleanup_key = key.clone();
    use_drop(move || {
        let mut saved = state.peek().clone();
        saved.loading = false;
        saved.scroll = scroll_y();
        cleanup_cache.borrow_mut().insert(cleanup_key, saved);
    });
    let mut show_all = use_signal(|| false);
    let data = state();
    let list_ids = Rc::new(data.items.iter().map(|item| item.id).collect::<Vec<_>>());
    let empty = if prefix == "images" {
        crate::i18n::text("No images found")
    } else if prefix == "videos" {
        crate::i18n::text("No videos found")
    } else if prefix == "favorites" {
        crate::i18n::text("No favorites yet")
    } else {
        crate::i18n::text("No media found")
    };
    rsx! {
        // Lists refresh on demand only when a finished task changed them (U3).
        if version!=seen(){div{class:"library-refresh",role:"status",
            Button{variant:ButtonVariant::Primary,disabled:data.loading,onclick:move |_|{store.invalidate(&prefix);seen.set(version);fetch.call(true);},{crate::i18n::t("New items — Refresh")}}
        }}
        if !data.initialized && data.loading{div{class:"media-grid",aria_label:crate::i18n::t("Loading media"),for index in 0..10{div{key:"{index}",Skeleton{height:"200px"}}}}}
        if data.items.is_empty() && data.initialized && !data.loading && data.error.is_none(){div{class:"empty-state",h2{"{empty}"}p{if empty==crate::i18n::text("No favorites yet"){{crate::i18n::t("Mark images or videos as favorites to see them here.")}}else{{crate::i18n::t("Try adjusting your filters or adding new media.")}}}}}
        InfiniteList{item_count:data.items.len(),has_more:data.has_more(),loading:data.loading,error:data.error.clone(),cursor_key:Some(format!("{}:{}",data.generation,data.cursor.as_deref().unwrap_or("first"))),onloadmore:move |_|fetch.call(false),
            if data.items.len()>200{Button{variant:ButtonVariant::Quiet,onclick:move |_|show_all.toggle(),if show_all(){{crate::i18n::t("Use windowed scrolling")}}else{{crate::i18n::t("Show all loaded items")}}}}
            if data.items.len()>200 && !show_all(){super::window::WindowedMediaGrid{items:data.items,list_key:key.clone(),ids:list_ids,restore_scroll:data.scroll}}else{
                div{class:"media-grid",aria_label:crate::i18n::t("Media gallery"),for item in data.items{MediaCard{key:"{item.id}",media:item,list_key:key.clone(),navigation_ids:list_ids.clone()}}}
            }
        }
    }
}

/// Only the fields rendered by a card. Person appearances deliberately omit
/// library timestamps, view counts and favorites in their API contract.
#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CardMedia {
    pub id: i64,
    pub filename: String,
    pub path: String,
    pub thumbnail_path: Option<String>,
    pub duration: Option<f64>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    #[serde(default)]
    pub is_favorite: bool,
}
impl From<MediaPreview> for CardMedia {
    fn from(m: MediaPreview) -> Self {
        Self {
            id: m.id,
            filename: m.filename,
            path: m.path,
            thumbnail_path: m.thumbnail_path,
            duration: m.duration,
            width: m.width,
            height: m.height,
            is_favorite: m.is_favorite,
        }
    }
}
impl From<omoide_types::PersonMedia> for CardMedia {
    fn from(m: omoide_types::PersonMedia) -> Self {
        Self {
            id: m.id,
            filename: m.filename,
            path: m.path,
            thumbnail_path: m.thumbnail_path,
            duration: m.duration,
            width: m.width,
            height: m.height,
            is_favorite: false,
        }
    }
}

#[component]
pub fn MediaCard(
    #[props(into)] media: CardMedia,
    #[props(default)] list_key: String,
    #[props(default, into)] navigation_ids: Rc<Vec<i64>>,
) -> Element {
    let api = use_context::<ApiClient>();
    let config = use_context::<RuntimeConfig>();
    let store = use_library_store();
    let mut selection_state = store.selection;
    let mut navigation_state = store.navigation;
    let favorite_store = store.clone();
    let toast = use_toasts();
    let nav = use_navigator();
    let current = use_route::<Route>();
    let mut busy = use_signal(|| false);
    let mut failed = use_signal(|| false);
    let mut recovered_preview = use_signal(|| None::<String>);
    let mut preview_revision = use_signal(|| 0_u32);
    let mut hover = use_signal(|| false);
    let selecting = store.selection.read().enabled;
    let selected = store.selection.read().ids.contains(&media.id);
    let favorite = store
        .favorites
        .read()
        .get(&media.id)
        .copied()
        .unwrap_or(media.is_favorite);
    let gif = media.filename.to_lowercase().ends_with(".gif")
        || media.path.to_lowercase().ends_with(".gif");
    let video = media.duration.is_some() && !gif;
    let url = original(&media.path);
    let drag_path = media.path.clone();
    let drag_url = absolute_url(&url);
    let drag_name = media.filename.clone();
    let preview_url = url.clone();
    let preview = use_resource(move || {
        let active = hover() && video;
        let preview_url = preview_url.clone();
        async move {
            if active {
                #[cfg(target_arch = "wasm32")]
                gloo_timers::future::TimeoutFuture::new(200).await;
                Some(preview_url)
            } else {
                None
            }
        }
    });
    let src = if gif && config.meme_mode {
        url.clone()
    } else {
        crate::interop::thumbnail_url(
            media
                .thumbnail_path
                .as_deref()
                .filter(|v| !v.is_empty())
                .unwrap_or(&format!("{}.jpg", media.id)),
        )
    };
    let src = recovered_preview()
        .map(|url| format!("{url}?retry={}", preview_revision()))
        .unwrap_or(src);
    let id = media.id;
    let dimensions = media
        .width
        .zip(media.height)
        .map(|(w, h)| format!("{w}×{h}"))
        .unwrap_or_default();
    rsx! {article{class:if selected{"media-card selected"}else{"media-card"},"data-media-id":"{id}",aria_label:media.filename.clone(),
        a{class:"media-card-link",href:"/medium/{id}",role:if selecting{"checkbox"}else{"link"},aria_checked:selecting.then(||selected.to_string()),aria_label:if selecting{crate::i18n::tr("Select {0}", &[("0", media.filename.to_string())])}else{crate::i18n::tr("Open {0}", &[("0", media.filename.to_string())])},
            onkeydown:move |event|{if selecting && event.key()==Key::Character(" ".into()){event.prevent_default();selection_state.write().toggle(id);}},
            onclick:move |event|{
                if selecting{event.prevent_default();selection_state.write().toggle(id);}
                else if !event.modifiers().ctrl() && !event.modifiers().meta() && !event.modifiers().shift(){event.prevent_default();let return_to=if matches!(current,Route::MediaDetail{..}) && !navigation_state.peek().return_to.is_empty(){navigation_state.peek().return_to.clone()}else{current.to_string()};navigation_state.set(MediaNavigation{key:list_key.clone(),ids:navigation_ids.as_ref().clone(),return_to});nav.push(Route::MediaDetail{id:id.to_string(),params:RouteQuery::default()});}
            },onmouseenter:move |_|{if !selecting{hover.set(true);}},onmouseleave:move |_|hover.set(false),
            draggable:!video && !selecting,
            ondragstart:move |event|{if video || selecting{event.prevent_default();return;}let transfer=event.data_transfer();transfer.set_effect_allowed("copy");
                let file_uri=file_uri(&drag_path);let _=transfer.set_data("text/uri-list",&format!("{}{}",drag_url,file_uri.map(|uri|format!("\r\n{uri}")).unwrap_or_default()));
                let _=transfer.set_data("text/plain",&drag_path);let _=transfer.set_data("DownloadURL",&format!("{}:{}:{}",mime(&drag_name),drag_name,drag_url));let _=transfer.set_data("text/html",&format!("<img src=\"{}\">",drag_url));event.stop_propagation();
            },
            img{src,alt:media.filename.clone(),loading:"lazy",class:if failed(){"media-thumb broken"}else{"media-thumb"},onerror:move |_|failed.set(true)}
            if failed(){span{class:"media-image-error",crate::ui::PreviewRecovery{media_id:id,onready:move |url|{recovered_preview.set(Some(url));preview_revision+=1;failed.set(false);}}}}
            if video && hover() && !selecting && let Some(Some(src))=preview(){video{src,autoplay:true,muted:true,r#loop:true,playsinline:true,preload:"metadata",class:"media-preview",aria_hidden:"true",onmounted:move |event|mute_preview(&event.data())}}
            if video{span{class:"media-duration","▶ {duration_label(media.duration.unwrap_or(0.0))}"}}
            span{class:"media-dimensions","{dimensions}"}
            if selecting{span{class:"media-selection",aria_hidden:"true",if selected{"☑"}else{"☐"}}}
        }
        if !selecting && !config.presentation_mode{
            button{r#type:"button",class:"media-favorite",aria_label:if favorite{crate::i18n::t("Remove from favorites")}else{crate::i18n::t("Add to favorites")},aria_pressed:favorite.to_string(),disabled:busy(),onclick:move |_|{
                if *busy.peek(){return;}busy.set(true);let mut store=favorite_store.clone();spawn(async move{match api.favorite(id,!favorite).await{Ok(media)=>store.set_favorite(id,media.is_favorite),Err(error)=>toast.push(Tone::Error,error.message)}busy.set(false);});
            },Icon{kind:IconKind::Heart}}
        }else if !selecting && favorite{span{class:"media-favorite is-favorite",role:"img",aria_label:crate::i18n::t("Favorite"),Icon{kind:IconKind::Heart}}}
        p{class:"media-caption",title:media.filename.clone(),"{media.filename}"}
    }}
}

#[cfg(target_arch = "wasm32")]
fn mute_preview(data: &MountedData) {
    use wasm_bindgen::JsCast;
    if let Some(video) = data
        .downcast::<web_sys::Element>()
        .and_then(|e| e.dyn_ref::<web_sys::HtmlMediaElement>())
    {
        video.set_muted(true);
    }
}
#[cfg(not(target_arch = "wasm32"))]
fn mute_preview(_: &MountedData) {}
fn absolute_url(url: &str) -> String {
    #[cfg(target_arch = "wasm32")]
    {
        web_sys::window()
            .and_then(|w| w.location().origin().ok())
            .map(|origin| format!("{origin}{url}"))
            .unwrap_or_else(|| url.into())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        url.into()
    }
}
fn file_uri(path: &str) -> Option<String> {
    let normalized = path.replace('\\', "/");
    let encoded = original(&normalized)
        .trim_start_matches("/originals/")
        .replacen("%3A", ":", 1);
    if normalized.starts_with('/') {
        Some(format!("file://{encoded}"))
    } else if normalized.as_bytes().get(1) == Some(&b':') {
        Some(format!("file:///{encoded}"))
    } else {
        None
    }
}
fn mime(name: &str) -> &'static str {
    match name
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "tif" | "tiff" => "image/tiff",
        _ => "application/octet-stream",
    }
}

#[component]
pub fn SelectableMediaTile(
    media: MediaPreview,
    caption: String,
    selected: bool,
    ontoggle: EventHandler<i64>,
) -> Element {
    let id = media.id;
    rsx! {article{class:if selected{"media-card selected"}else{"media-card"},
        Link{to:Route::MediaDetail{id:id.to_string(),params:RouteQuery::default()},img{class:"media-thumb",src:thumb(&media),alt:media.filename.clone(),loading:"lazy"}}
        label{class:"tile-select",input{r#type:"checkbox",checked:selected,onchange:move |_|ontoggle.call(id)}{crate::i18n::tr("Select {0}", &[("0", media.filename.to_string())])}}
        p{class:"media-caption","{caption}"}
    }}
}
