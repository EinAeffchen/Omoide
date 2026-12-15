use super::use_search_store;
use crate::{
    api::{ApiClient, RequestAbort, search::SearchCategory},
    config::RuntimeConfig,
    routes::{Route, RouteQuery},
    ui::{Button, ButtonVariant, IconButton, IconKind},
};
use dioxus::prelude::*;
use std::rc::Rc;

#[component]
pub fn HeaderSearch() -> Element {
    let config = use_context::<RuntimeConfig>();
    let api = use_context::<ApiClient>();
    let tasks = crate::tasks::use_task_events(false);
    let mut store = use_search_store();
    let route = use_route::<Route>();
    let nav = use_navigator();
    let mut query = use_signal(String::new);
    let mut category = use_signal(|| "media".to_owned());
    let mut file = use_signal(|| None::<web_sys::File>);
    let mut input = use_signal(|| None::<Rc<MountedData>>);
    use_effect(use_reactive((&route,), move |(route,)| {
        file.set(None);
        if let Route::Search { params } = route {
            query.set(params.get("query").unwrap_or("").into());
            let value = SearchCategory::parse(params.get("category"));
            category.set(
                if value == SearchCategory::Person && !config.enable_people {
                    "media"
                } else {
                    value.key()
                }
                .into(),
            );
        }
    }));
    let upload = use_resource(move || {
        let file = file();
        async move {
            let Some(file) = file else {
                return Ok(());
            };
            let abort = RequestAbort::new();
            let version = tasks.snapshot.peek().version(&["rebuild_clip_index"]);
            let items = api.image_search(file, abort.signal()).await?;
            if version != tasks.snapshot.peek().version(&["rebuild_clip_index"]) {
                return Err(crate::api::ApiError {
                    status: Some(409),
                    message: crate::i18n::t(
                        "The CLIP index changed. Start the image search again.",
                    ),
                    aborted: false,
                });
            }
            store.image_sequence += 1;
            let token = store.image_sequence.peek().to_string();
            store.images.write().insert(token.clone(), items);
            nav.push(Route::Search {
                params: RouteQuery(vec![
                    ("category".into(), "media".into()),
                    ("query".into(), crate::i18n::text("Image Search").into()),
                    ("image".into(), token),
                ]),
            });
            Ok::<(), crate::api::ApiError>(())
        }
    });
    let pending = file.read().is_some() && upload.pending();
    let warmup = use_resource(use_reactive((&pending,), move |(pending,)| async move {
        #[cfg(target_arch = "wasm32")]
        if pending {
            gloo_timers::future::TimeoutFuture::new(700).await;
        }
        pending
    }));
    rsx! {div{class:"search-wrap",
        form{class:"search-form",role:"search",onsubmit:move |e|{e.prevent_default();let query=query().trim().to_owned();if query.is_empty(){return;}file.set(None);let category=SearchCategory::parse(Some(&category()));store.begin_text(category,query.clone());nav.push(Route::Search{params:RouteQuery(vec![("category".into(),category.key().into()),("query".into(),query)])});},
            label{class:"sr-only",r#for:"search-category",{crate::i18n::t("Search category")}}
            span{class:"select-chevron",select{id:"search-category",value:category(),onchange:move |e|category.set(e.value()),
                option{value:"media",selected:category()=="media",{crate::i18n::t("Media")}}
                if config.enable_people{option{value:"person",selected:category()=="person",{crate::i18n::t("People")}}}
                option{value:"tag",selected:category()=="tag",{crate::i18n::t("Tags")}}option{value:"scene",selected:category()=="scene",{crate::i18n::t("Scenes")}}
            }}
            label{class:"sr-only",r#for:"library-search",{crate::i18n::t("Search your library")}}
            input{id:"library-search",r#type:"search",placeholder:crate::i18n::t("Search your library…"),value:query(),oninput:move |e|query.set(e.value())}
            IconButton{label:crate::i18n::t("Search by image"),icon:IconKind::Image,onclick:move |_|{if let Some(data)=input.peek().as_ref(){open_file(data);}}}
            Button{kind:"submit",{crate::i18n::t("Search")}}
        }
        input{id:"search-image-file",r#type:"file",accept:"image/*",hidden:true,onmounted:move |e|input.set(Some(e.data())),onchange:move |e|{
            if let Some(data)=e.files().first() && let Some(selected)=data.inner().downcast_ref::<web_sys::File>(){file.set(Some(selected.clone()));}
            if let Some(data)=input.peek().as_ref(){clear_file(data);}
        }}
        if pending{div{class:"search-upload-status",role:"status",if warmup()==Some(true){{crate::i18n::t("Warming up AI models for image search. The first search can take a minute.")}}else{{crate::i18n::t("Searching by image…")}}Button{variant:ButtonVariant::Quiet,onclick:move |_|file.set(None),{crate::i18n::t("Cancel image search")}}}}
        if file.read().is_some() && !upload.pending() && let Some(Err(error))=upload(){div{class:"search-upload-status",role:"alert",{crate::i18n::tr("Image search failed: {0}", &[("0", format!("{:}", error))])} Button{variant:ButtonVariant::Quiet,onclick:move |_|file.set(None),{crate::i18n::t("Dismiss image search error")}}}}
    }}
}
fn open_file(data: &MountedData) {
    #[cfg(target_arch = "wasm32")]
    if let Some(input) = file_element(data) {
        input.click();
    }
    let _ = data;
}
fn clear_file(data: &MountedData) {
    #[cfg(target_arch = "wasm32")]
    if let Some(input) = file_element(data) {
        input.set_value("");
    }
    let _ = data;
}
#[cfg(target_arch = "wasm32")]
fn file_element(data: &MountedData) -> Option<&web_sys::HtmlInputElement> {
    use wasm_bindgen::JsCast;
    data.downcast::<web_sys::Element>()?.dyn_ref()
}
