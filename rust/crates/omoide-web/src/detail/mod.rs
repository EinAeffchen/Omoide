//! Media detail modal and its lazy tabs. API data belongs to this route scope.
mod model;
mod people;
mod scenes;
mod tabs;
mod viewer;
use crate::{
    api::{ApiClient, RequestAbort},
    config::RuntimeConfig,
    library::use_library_store,
    routes::{Route, RouteQuery},
    tasks::use_task_events,
    ui::{
        Button, ButtonVariant, Choice, Dialog, Icon, IconButton, IconKind, Menu, Tabs, Tone,
        use_toasts,
    },
};
use dioxus::prelude::*;
use omoide_types::{MediaDetail, ProcessingTaskRead, TaskStatus};

#[derive(Clone, Copy)]
pub(super) struct DetailContext {
    pub id: i64,
    pub data: Signal<Option<MediaDetail>>,
    pub revision: Signal<u64>,
    pub seek: Signal<(f64, u64)>,
    pub position: Signal<f64>,
    pub cleanup: Signal<bool>,
    pub original_boxes: Signal<Option<bool>>,
    pub selected_faces: Signal<Vec<i64>>,
}
impl DetailContext {
    pub fn reload(mut self) {
        self.revision += 1;
    }
    pub fn seek_to(mut self, time: f64) {
        let next = self.seek.peek().1 + 1;
        self.seek.set((time, next));
    }
}

#[component]
pub fn MediaDetailPage(id: String, params: RouteQuery) -> Element {
    let tab = crate::history::use_view_signal("tab", String::new);
    match id.parse::<i64>() {
        Ok(id) => rsx! {for key in [id]{DetailRoute{key:"{key}",id:key,params:params.clone(),tab}}},
        Err(_) => {
            rsx! {section{class:"page",h1{{crate::i18n::t("Media")}}p{role:"alert",{crate::i18n::t("Invalid media ID.")}}Link{to:Route::Home{params:RouteQuery::default()},{crate::i18n::t("Return to library")}}}}
        }
    }
}
#[component]
fn DetailRoute(id: i64, params: RouteQuery, mut tab: Signal<String>) -> Element {
    let api = use_context::<ApiClient>();
    let config = use_context::<RuntimeConfig>();
    let store = use_library_store();
    let search_store = crate::search::use_search_store();
    let nav = use_navigator();
    let toast = use_toasts();
    let mut data = use_signal(|| None::<MediaDetail>);
    let revision = use_signal(|| 0_u64);
    let seek = use_signal(|| {
        (
            params.get("t").and_then(model::parse_time).unwrap_or(0.0),
            0_u64,
        )
    });
    let position = use_signal(|| 0.0);
    // These are scoped to the current media, never to history or preferences.
    let cleanup = use_signal(|| false);
    let original_boxes = use_signal(|| None);
    let selected_faces = use_signal(Vec::new);
    let ctx = use_context_provider(|| DetailContext {
        cleanup,
        original_boxes,
        selected_faces,
        id,
        data,
        revision,
        seek,
        position,
    });
    use_effect(use_reactive((&params,), move |(params,)| {
        if let Some(time) = params.get("t").and_then(model::parse_time) {
            ctx.seek_to(time);
        }
    }));
    let events = use_task_events(true);
    // Subscribe to completions, not every progress poll.
    let task_version = use_memo(move || {
        events.snapshot.read().version(&[
            "scan",
            "process_media",
            "run_processor",
            "run_processor_for_media",
            "auto_tag_custom",
            "convert_media",
            "convert_videos",
        ])
    });
    let mut fetch = use_resource(move || {
        let _ = revision();
        let _ = (store.tag_version)();
        let _ = task_version();
        async move {
            let abort = RequestAbort::new();
            let result = api.media(id, abort.signal()).await;
            match result {
                Ok(value) => {
                    data.set(Some(value));
                    Ok(())
                }
                Err(e) => Err(e),
            }
        }
    });
    let settings = use_resource(move || async move {
        if config.presentation_mode {
            None
        } else {
            let abort = RequestAbort::new();
            api.home_settings(abort.signal()).await.ok()
        }
    });
    let binary = settings()
        .flatten()
        .is_some_and(|s| s.general.is_binary && !s.general.is_docker);
    let current = data();
    let navigation = (store.navigation)();
    let index = navigation.ids.iter().position(|v| *v == id);
    let previous = index
        .and_then(|i| i.checked_sub(1))
        .and_then(|i| navigation.ids.get(i))
        .copied();
    let next = index.and_then(|i| navigation.ids.get(i + 1)).copied();
    let return_to = if navigation.ids.contains(&id) && !navigation.return_to.is_empty() {
        navigation.return_to.clone()
    } else {
        "/".into()
    };
    let close_to = return_to.clone();
    let close = use_callback(move |_| {
        // A viewer opened within the app already has a return entry.
        // Replacing it would leave two copies of the results in history.
        if nav.can_go_back() {
            nav.go_back();
        } else {
            nav.replace(close_to.clone());
        }
    });
    let go = use_callback(move |target: Option<i64>| {
        if let Some(id) = target {
            nav.replace(Route::MediaDetail {
                id: id.to_string(),
                params: RouteQuery::default(),
            });
        }
    });
    let mut action = use_signal(String::new);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let mut notice = use_signal(|| None::<String>);
    let mut mode = use_signal(String::new);
    let mut acknowledged = use_signal(|| false);
    let mut task_id = use_signal(|| None::<String>);
    let mut task_state = use_signal(|| None::<ProcessingTaskRead>);
    let mut task_poll = use_resource(move || {
        let task_id = task_id();
        async move {
            let Some(task_id) = task_id else {
                return Ok(());
            };
            loop {
                let abort = RequestAbort::new();
                let task = api.task(&task_id, abort.signal()).await?;
                let done = !matches!(task.status, TaskStatus::Pending | TaskStatus::Running);
                let completed = task.status == TaskStatus::Completed;
                task_state.set(Some(task));
                if done {
                    if completed {
                        ctx.reload();
                    }
                    break;
                }
                #[cfg(target_arch = "wasm32")]
                gloo_timers::future::TimeoutFuture::new(1500).await;
                #[cfg(not(target_arch = "wasm32"))]
                std::future::pending::<()>().await;
            }
            Ok::<(), crate::api::ApiError>(())
        }
    });
    let mutation = use_callback(move |kind: String| {
        if *busy.peek() || config.presentation_mode {
            return;
        }
        busy.set(true);
        error.set(None);
        notice.set(None);
        let mut store = store.clone();
        let mut search_store = search_store.clone();
        let return_to = return_to.clone();
        spawn(async move {
            let result = match kind.as_str() {
                "favorite" => {
                    let desired = !data.peek().as_ref().is_some_and(|d| d.media.is_favorite);
                    api.favorite(id, desired).await.map(|media| {
                        store.set_favorite(id, media.is_favorite);
                        if let Some(d) = data.write().as_mut() {
                            d.media = media;
                        }
                    })
                }
                "deleteRecord" | "deleteFile" => {
                    api.delete_media(id, kind == "deleteFile").await.map(|_| {
                        store.remove_media(id);
                        search_store.remove_media(id);
                        nav.replace(return_to);
                    })
                }
                "convert" => api.convert_media(id, &mode()).await.map(|task| {
                    task_id.set(Some(task.id));
                    events.refresh();
                }),
                _ => api.detail_action(id, &kind).await,
            };
            match result {
                Ok(()) => {
                    action.set(String::new());
                    if !["favorite", "deleteRecord", "deleteFile"].contains(&kind.as_str()) {
                        notice.set(Some(
                            if kind == "xmp" {
                                crate::i18n::text("XMP sidecar exported.")
                            } else if kind == "convert" {
                                crate::i18n::text("Conversion started.")
                            } else {
                                crate::i18n::text("Opened.")
                            }
                            .into(),
                        ));
                    }
                }
                Err(e) => {
                    error.set(Some(e.message.clone()));
                    toast.push(Tone::Error, e.message);
                }
            }
            busy.set(false);
        });
    });
    let mut touch = use_signal(|| None::<(f64, f64)>);
    let mut info =
        use_signal(|| crate::library::preference("viewerInfoOpen").as_deref() != Some("false"));
    let mut hint = use_signal(|| !session_seen("swipeHintShown"));
    let title = current
        .as_ref()
        .map(|d| d.media.filename.clone())
        .unwrap_or_else(|| crate::i18n::text("Media").into());
    let task = task_state();
    let show_info = info() && current.is_some();
    rsx! {document::Title{{crate::i18n::tr("{0} · Omoide", &[("0", title.to_string())])}}
        Dialog{open:true,title:crate::i18n::t("Media detail"),class:"media-detail-dialog",busy:busy(),onclose:move |_|close.call(()),onkeydown:move |event:KeyboardEvent|{if busy() || !action.read().is_empty() || editing_focus(){return;}let target=match event.key(){Key::ArrowLeft=>previous,Key::ArrowRight=>next,_=>None};if target.is_some(){event.prevent_default();go.call(target);}},
            // One toolbar (U5): back to the results, previous/next with the
            // position, favorite and everything else under More.
            div{class:if show_info{"media-viewer info-open"}else{"media-viewer"},
                div{class:"viewer-toolbar",role:"toolbar",aria_label:crate::i18n::t("Media viewer"),
                    IconButton{label:crate::i18n::t("Back to results"),icon:IconKind::ArrowLeft,onclick:move |_|close.call(())}
                    div{class:"viewer-stepper",
                        IconButton{label:crate::i18n::t("Previous media"),icon:IconKind::ChevronLeft,disabled:previous.is_none() || fetch.pending(),onclick:move |_|go.call(previous)}
                        if let Some(i)=index{span{class:"viewer-position",aria_label:crate::i18n::tr("Item {0} of {1}", &[("0", format!("{:}", i+1)), ("1", format!("{:}", navigation.ids.len()))]),"{i+1} / {navigation.ids.len()}"}}
                        IconButton{label:crate::i18n::t("Next media"),icon:IconKind::ChevronRight,disabled:next.is_none() || fetch.pending(),onclick:move |_|go.call(next)}
                    }
                    strong{class:"viewer-title",title:title.clone(),"{title}"}
                    if let Some(detail)=current.clone(){
                        if !config.presentation_mode{
                            button{r#type:"button",class:if detail.media.is_favorite{"ui-icon-button viewer-favorite is-favorite"}else{"ui-icon-button viewer-favorite"},aria_pressed:detail.media.is_favorite.to_string(),aria_label:if detail.media.is_favorite{crate::i18n::t("Remove from favorites")}else{crate::i18n::t("Add to favorites")},title:if detail.media.is_favorite{crate::i18n::t("Remove from favorites")}else{crate::i18n::t("Add to favorites")},disabled:busy(),onclick:move |_|mutation.call("favorite".into()),Icon{kind:IconKind::Heart}}
                        }
                        IconButton{label:if info(){crate::i18n::t("Hide details")}else{crate::i18n::t("Show details")},icon:IconKind::Info,onclick:move |_|{let v=!info();info.set(v);crate::library::save_preference("viewerInfoOpen",if v{"true"}else{"false"});}}
                        if !config.presentation_mode{
                            Menu{label:crate::i18n::t("More"),options:more_actions(&detail,binary),onselect:move |key:String|{
                                match key.as_str(){"convert"=>{mode.set(String::new());acknowledged.set(false);error.set(None);action.set("convert".into());}
                                    "deleteRecord" | "deleteFile"=>{error.set(None);action.set(key);}
                                    _=>mutation.call(key)}
                            }}
                        }
                    }
                }
                div{class:"viewer-stage",ontouchstart:move |e|{if let Some(t)=e.touches().first(){let p=t.client_coordinates();touch.set(Some((p.x,p.y)));}},ontouchend:move |e|{if let (Some((x,y)),Some(t))=(touch(),e.touches_changed().first()){let p=t.client_coordinates();if (p.x-x).abs()>50.0 && (p.x-x).abs()>(p.y-y).abs()*1.5{go.call(if p.x<x{next}else{previous});}}touch.set(None);},
                    if let Some(Err(e))=fetch(){div{class:"viewer-message",p{role:"alert","{e}"}Button{onclick:move |_|fetch.restart(),{crate::i18n::t("Retry media")}}}}
                    if current.is_none() && fetch.pending(){p{class:"viewer-message",role:"status",{crate::i18n::t("Loading media…")}}}
                    if let Some(detail)=current.clone(){
                        if show_info && tab()=="people" && cleanup() && config.enable_people && !config.presentation_mode && detail.media.duration.is_none(){
                            people::CleanupPhoto{detail}
                        }else{
                            viewer::MediaDisplay{media:detail.media.clone(),converted:detail.converted_available}
                        }
                    }
                    // Messages stay visible with the details panel closed (U5).
                    div{class:"viewer-notices",
                        if action().is_empty(){if let Some(e)=error(){p{role:"alert","{e}"}}}
                        if let Some(message)=notice(){crate::ui::Snackbar{message,tone:Tone::Success,onclose:move |_|notice.set(None)}}
                        if let Some(Err(e))=task_poll(){p{role:"alert",{crate::i18n::tr("Could not refresh conversion status: {0}", &[("0", format!("{:}", e))])}}Button{onclick:move |_|task_poll.restart(),{crate::i18n::t("Retry conversion status")}}}
                        if let Some(task)=task.clone(){p{role:"status",{crate::i18n::tr("Conversion: {0} · {1}%", &[("0", format!("{:?}", task.status)), ("1", format!("{:}", task.processed))])}}}
                    }
                    if hint() && !cleanup() && (previous.is_some() || next.is_some()){div{class:"swipe-hint",p{{crate::i18n::t("Swipe left or right to browse media.")}}Button{variant:ButtonVariant::Quiet,onclick:move |_|{hint.set(false);session_mark("swipeHintShown");},{crate::i18n::t("Got it")}}}}
                }
                if show_info{aside{class:"viewer-info",aria_label:crate::i18n::t("Details"),
                    if let Some(detail)=current{
                        header{class:"detail-header",h1{"{detail.media.filename}"}
                            if let Some(raw)=detail.media.derived_from_id{Link{to:Route::MediaDetail{id:raw.to_string(),params:RouteQuery::default()},{crate::i18n::t("View RAW original")}}}
                        }
                        ContentTabs{detail,tab}
                    }
                }}
            }
        }
        Dialog{open:!action().is_empty(),busy:busy(),title:match action().as_str(){"convert"=>crate::i18n::text("Convert to a playable MP4?"),"deleteFile"=>crate::i18n::text("Delete file from disk?"),_=>crate::i18n::text("Remove from library?")},onclose:move |_|action.set(String::new()),
            if let Some(e)=error(){p{role:"alert","{e}"}}
            if action()=="convert"{
                p{{crate::i18n::t("Converting re-encodes the video and can take a while.")}}
                label{input{r#type:"radio",name:"conversion-mode",checked:mode()=="keep_original",disabled:busy(),onchange:move |_|{mode.set("keep_original".into());acknowledged.set(false);}}{crate::i18n::t("Keep the original — store a playable copy in Omoide's data folder")}}
                label{input{r#type:"radio",name:"conversion-mode",checked:mode()=="replace_original",disabled:busy(),onchange:move |_|{mode.set("replace_original".into());acknowledged.set(false);}}{crate::i18n::t("Replace the original — delete it after successful conversion")}}
                if mode()=="replace_original"{label{input{r#type:"checkbox",checked:acknowledged(),disabled:busy(),onchange:move |e|acknowledged.set(e.checked())}{crate::i18n::t("I understand that the original file will be permanently deleted.")}}}
            }else if action()=="deleteFile"{p{{crate::i18n::t("The file will be permanently deleted from disk. This cannot be undone.")}}}else{p{{crate::i18n::t("The database record is removed. The file is kept and can be re-imported by scanning.")}}}
            div{class:"ui-dialog-actions",Button{disabled:busy(),variant:ButtonVariant::Quiet,onclick:move |_|action.set(String::new()),{crate::i18n::t("Cancel")}}Button{loading:busy(),variant:if action()=="convert"{ButtonVariant::Primary}else{ButtonVariant::Danger},disabled:action()=="convert" && !(mode()=="keep_original" || (mode()=="replace_original" && acknowledged())),onclick:move |_|mutation.call(action()),if action()=="convert"{{crate::i18n::t("Confirm conversion")}}else if action()=="deleteFile"{{crate::i18n::t("Delete file permanently")}}else{{crate::i18n::t("Remove record")}}}}
        }
    }
}
#[component]
fn ContentTabs(detail: MediaDetail, mut tab: Signal<String>) -> Element {
    let config = use_context::<RuntimeConfig>();
    let video = detail.media.duration.is_some();
    let mut options = vec![];
    if video {
        options.push(Choice::new("scenes", crate::i18n::text("Scenes")));
    }
    options.push(Choice::new("similar", crate::i18n::text("Similar")));
    if config.enable_people {
        options.push(Choice::new(
            "people",
            crate::i18n::tr(
                "People ({0})",
                &[("0", format!("{:}", detail.persons.len()))],
            ),
        ));
    }
    options.extend([
        Choice::new("tags", crate::i18n::text("Tags")),
        Choice::new("exif", crate::i18n::text("Exif Data")),
    ]);
    if !config.presentation_mode {
        options.push(Choice::new("processors", crate::i18n::text("Processors")));
    }
    let active = if options.iter().any(|c| c.value == tab()) {
        tab()
    } else {
        options[0].value.clone()
    };
    rsx! {section{class:"detail-tabs",Tabs{id:"media-tabs",label:crate::i18n::t("Media content tabs"),selected:active.clone(),options,onchange:move |v|tab.set(v)}div{role:"tabpanel",id:"media-tabs-panel-{active}",aria_labelledby:"media-tabs-tab-{active}",match active.as_str(){"scenes"=>rsx!{scenes::SceneManager{duration:detail.media.duration.unwrap_or_default(),persons:detail.persons}},"people"=>rsx!{people::DetectedPeople{detail}},"tags"=>rsx!{tabs::MediaTags{tags:detail.media.tags}},"exif"=>rsx!{tabs::MediaExif{}},"processors"=>rsx!{tabs::MediaProcessors{}},_=>rsx!{tabs::RelatedContent{}}}}}}
}
fn editing_focus() -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.active_element())
            .is_some_and(|e| {
                e.closest("input,textarea,select,video,[role=tablist],.image-lightbox,[contenteditable=true]")
                    .ok()
                    .flatten()
                    .is_some()
            })
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        false
    }
}
fn session_seen(key: &str) -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        web_sys::window()
            .and_then(|w| w.session_storage().ok().flatten())
            .and_then(|s| s.get_item(key).ok().flatten())
            .is_some()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = key;
        false
    }
}
fn session_mark(key: &str) {
    #[cfg(target_arch = "wasm32")]
    if let Some(s) = web_sys::window().and_then(|w| w.session_storage().ok().flatten()) {
        let _ = s.set_item(key, "true");
    }
    #[cfg(not(target_arch = "wasm32"))]
    let _ = key;
}
/// Less frequent viewer actions, in the order of the former button row.
fn more_actions(detail: &MediaDetail, binary: bool) -> Vec<Choice> {
    let mut actions = vec![Choice::new("xmp", crate::i18n::text("Export XMP sidecar"))];
    if detail.tinge_available {
        actions.push(Choice::new(
            "open-tinge",
            crate::i18n::text("Open in Tinge"),
        ));
    }
    if binary {
        actions.push(Choice::new("open-file", crate::i18n::text("Open file")));
        actions.push(Choice::new("open-folder", crate::i18n::text("Open folder")));
    }
    if detail.media.duration.is_some() {
        actions.push(Choice::new("convert", crate::i18n::text("Convert…")));
    }
    actions.push(Choice::new(
        "deleteRecord",
        crate::i18n::text("Remove from library…"),
    ));
    actions.push(Choice::new("deleteFile", crate::i18n::text("Delete file…")));
    actions
}
