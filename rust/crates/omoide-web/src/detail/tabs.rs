use super::DetailContext;
use crate::{
    api::{ApiClient, RequestAbort, tasks::Processor},
    config::RuntimeConfig,
    library::{MediaCard, use_library_store},
    routes::Route,
    ui::{Autocomplete, AutocompleteSelection, Button, Choice, Tone, use_toasts},
};
use dioxus::prelude::*;
use omoide_types::TagSimple;

#[component]
pub fn RelatedContent() -> Element {
    let ctx = use_context::<DetailContext>();
    let api = use_context::<ApiClient>();
    let mut results = use_resource(move || async move {
        let abort = RequestAbort::new();
        api.similar_media(ctx.id, abort.signal()).await
    });
    rsx! {section{aria_label:"Similar content",
        if results.pending(){p{role:"status","Loading similar content…"}}
        match results(){Some(Ok(items))=>{let ids=items.iter().map(|m|m.id).collect::<Vec<_>>();rsx!{if items.is_empty(){p{"No similar content found."}}else{div{class:"media-grid related-grid",for item in items{MediaCard{key:"{item.id}",media:item,navigation_ids:ids.clone()}}}}}},Some(Err(e))=>rsx!{if e.status==Some(404){p{"No similar content found. Run image embeddings to enable similarity."}}else{p{role:"alert","{e}"}Button{onclick:move |_|results.restart(),"Retry similar content"}}},_=>rsx!{}}
    }}
}
#[component]
pub fn MediaExif() -> Element {
    let ctx = use_context::<DetailContext>();
    let api = use_context::<ApiClient>();
    let mut exif = use_resource(move || async move {
        let abort = RequestAbort::new();
        api.media_exif(ctx.id, abort.signal()).await
    });
    rsx! {section{aria_label:"EXIF metadata",
        if exif.pending(){p{role:"status","Loading EXIF data…"}}
        match exif(){Some(Ok(Some(value)))=>rsx!{
            dl{class:"exif-grid",for (label,text) in [
                ("Camera",[value.make,value.model].into_iter().flatten().collect::<Vec<_>>().join(" ")),
                ("Shot",value.timestamp.map(|t|t.to_string()).unwrap_or_default()),("Aperture",value.aperture.unwrap_or_default()),("Shutter speed",value.exposure_time.map(|t|format!("{t}s")).unwrap_or_default()),("ISO",value.iso.map(|v|v.to_string()).unwrap_or_default()),("Focal length",value.focal_length.map(|v|format!("{v}mm")).unwrap_or_default()),("City",value.city.unwrap_or_default()),("Country",value.country.unwrap_or_default())
            ]{if !text.is_empty(){div{dt{"{label}"}dd{"{text}"}}}}}
            if let (Some(lat),Some(lon))=(value.lat,value.lon){a{href:"/map?lat={lat}&lng={lon}","View on map ({lat}, {lon})"}}
        },Some(Ok(None))=>rsx!{p{"No EXIF data available."}},Some(Err(e))=>rsx!{p{role:"alert","{e}"}Button{onclick:move |_|exif.restart(),"Retry EXIF data"}},_=>rsx!{}}
    }}
}
#[component]
pub fn MediaTags(tags: Vec<TagSimple>) -> Element {
    let mut ctx = use_context::<DetailContext>();
    let api = use_context::<ApiClient>();
    let config = use_context::<RuntimeConfig>();
    let mut store = use_library_store();
    let toast = use_toasts();
    let mut query = use_signal(String::new);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let mut created = use_signal(|| None::<TagSimple>);
    let options = use_resource(move || {
        let _ = (store.tag_version)();
        let query = query();
        async move {
            let abort = RequestAbort::new();
            #[cfg(target_arch = "wasm32")]
            if !query.trim().is_empty() {
                gloo_timers::future::TimeoutFuture::new(300).await;
            }
            api.tag_options(&query, abort.signal()).await
        }
    });
    let available = options().and_then(Result::ok).unwrap_or_default();
    let choices = available
        .iter()
        .filter(|t| !tags.iter().any(|v| v.id == t.id))
        .map(|t| Choice::new(t.id.to_string(), &t.name))
        .collect();
    let add = use_callback(move |selection: AutocompleteSelection| {
        if *busy.peek()
            || options.pending()
            || !options.read().as_ref().is_some_and(Result::is_ok)
            || config.presentation_mode
        {
            return;
        }
        let existing = ctx
            .data
            .peek()
            .as_ref()
            .map(|d| d.media.tags.clone())
            .unwrap_or_default();
        let candidate = match selection {
            AutocompleteSelection::Existing(id) => {
                available.iter().find(|t| t.id.to_string() == id).cloned()
            }
            AutocompleteSelection::Create(name) => {
                let name = name.trim().to_lowercase();
                if name.is_empty() || existing.iter().any(|t| t.name.eq_ignore_ascii_case(&name)) {
                    return;
                }
                Some(
                    created
                        .peek()
                        .clone()
                        .filter(|t| t.name == name)
                        .unwrap_or(TagSimple { id: 0, name }),
                )
            }
        };
        let Some(candidate) = candidate else {
            return;
        };
        if existing.iter().any(|t| t.id == candidate.id && t.id != 0) {
            return;
        }
        busy.set(true);
        error.set(None);
        spawn(async move {
            let tag = if candidate.id == 0 {
                api.create_tag(&candidate.name).await.map(|t| TagSimple {
                    id: t.id,
                    name: t.name,
                })
            } else {
                Ok(candidate)
            };
            let result = match tag {
                Ok(tag) => {
                    created.set(Some(tag.clone()));
                    api.media_tag(ctx.id, tag.id, true).await.map(|_| tag)
                }
                Err(e) => Err(e),
            };
            match result {
                Ok(tag) => {
                    if let Some(d) = ctx.data.write().as_mut()
                        && !d.media.tags.iter().any(|t| t.id == tag.id)
                    {
                        d.media.tags.push(tag);
                    }
                    query.set(String::new());
                    created.set(None);
                    store.tag_version += 1;
                    toast.push(Tone::Success, "Tag added.");
                }
                Err(e) => error.set(Some(e.message)),
            }
            busy.set(false);
        });
    });
    let remove = use_callback(move |tag: i64| {
        if *busy.peek() || config.presentation_mode {
            return;
        }
        busy.set(true);
        error.set(None);
        spawn(async move {
            match api.media_tag(ctx.id, tag, false).await {
                Ok(()) => {
                    if let Some(d) = ctx.data.write().as_mut() {
                        d.media.tags.retain(|t| t.id != tag);
                    }
                    store.tag_version += 1;
                }
                Err(e) => error.set(Some(e.message)),
            }
            busy.set(false);
        });
    });
    rsx! {section{aria_label:"Media tags",
        if !config.presentation_mode{Autocomplete{id:"media-tag-search",label:"Add or create a tag",value:query(),options:choices,oninput:move |v|query.set(v),onselect:move |s|add.call(s),allow_create:!options.pending() && options.read().as_ref().is_some_and(Result::is_ok),loading:options.pending(),disabled:busy()}
            p{class:"library-muted","Removed tags stay excluded from automatic tagging. Add a tag again to undo this."}
            if let Some(Err(e))=options(){p{role:"alert","Tag search failed: {e}"}}
        }
        if let Some(e)=error(){p{role:"alert","{e}"}}
        if tags.is_empty(){p{"No tags assigned."}}
        div{class:"detail-tag-list",for tag in tags{div{class:"detail-tag",key:"{tag.id}",Link{to:Route::TagDetail{id:tag.id.to_string()},"{tag.name}"}if !config.presentation_mode{button{r#type:"button",aria_label:"Remove tag {tag.name}",disabled:busy(),onclick:move |_|remove.call(tag.id),"×"}}}}}
    }}
}
#[component]
pub fn MediaProcessors() -> Element {
    let ctx = use_context::<DetailContext>();
    let api = use_context::<ApiClient>();
    let events = crate::tasks::use_task_events(false);
    let toast = use_toasts();
    let mut selected = use_signal(|| vec!["faces".to_owned()]);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let mut started = use_signal(|| false);
    rsx! {section{aria_label:"Media processors",p{"Rerun selected processors only for this file."}div{class:"processor-options",for p in Processor::ALL{label{input{r#type:"checkbox",checked:selected.read().iter().any(|s|s==p.key()),disabled:busy(),onchange:move |_|{let mut values=selected.write();if let Some(i)=values.iter().position(|v|v==p.key()){values.remove(i);}else{values.push(p.key().into());}}}"{p.label()}"}}}
        if let Some(e)=error(){p{role:"alert","{e}"}}
        if started(){p{role:"status","Processor task started for this media."}}
        Button{loading:busy(),disabled:selected.read().is_empty(),onclick:move |_|{if *busy.peek(){return;}busy.set(true);error.set(None);started.set(false);let names=selected();spawn(async move{match api.rerun_media(vec![ctx.id],names).await{Ok(_)=>{started.set(true);events.refresh();toast.push(Tone::Success,"Processor task started for this media.");},Err(e)=>error.set(Some(e.message))}busy.set(false);});},"Run Selected Processors"}
    }}
}
