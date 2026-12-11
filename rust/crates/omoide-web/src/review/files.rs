use super::{MaintenanceNav, ResolveToolbar, bytes, toggle};
use crate::{
    actions::ActionDialog,
    api::{ApiClient, Method, Query},
    config::RuntimeConfig,
    data::use_paged,
    interop::thumbnail_url,
    ui::{Button, ButtonVariant, InfiniteList, Switch, TextField},
};
use dioxus::prelude::*;
use omoide_types::{BrokenMediaItem, MissingMediaRead};
use serde_json::{Value, json};

#[component]
pub fn MissingPage() -> Element {
    let invalidate = super::use_invalidate_media();
    let config = use_context::<RuntimeConfig>();
    let events = crate::tasks::use_task_events(true);
    let mut path = use_signal(String::new);
    let mut confirmed = use_signal(|| false);
    let mut revision = use_signal(|| 0_u64);
    let mut selected = use_signal(Vec::<i64>::new);
    let debounced = use_resource(move || {
        let path = path();
        async move {
            #[cfg(target_arch = "wasm32")]
            gloo_timers::future::TimeoutFuture::new(300).await;
            path.trim().to_owned()
        }
    });
    let prefix = debounced().unwrap_or_default();
    let version = revision() + events.snapshot.read().version(&["clean_missing_files"]);
    let pager = use_paged::<MissingMediaRead>(
        "/api/missing/".into(),
        Query::default()
            .push("path_prefix", &prefix)
            .push("include_confirmed", confirmed()),
        version,
    );
    let state = (pager.state)();
    let total = state.total.unwrap_or_default();
    let ids = state.items.iter().map(|v| v.id).collect::<Vec<_>>();
    let include_confirmed = confirmed();
    use_effect(use_reactive(
        (&prefix, &include_confirmed, &version),
        move |_| selected.set(vec![]),
    ));
    let mut pending = use_signal(String::new);
    let mut body = use_signal(|| Value::Null);
    let mut notice = use_signal(String::new);
    let request = use_callback(move |(kind, all): (String, bool)| {
        let ids = selected();
        if config.presentation_mode || (!all && ids.is_empty()) || (all && total == 0) {
            return;
        }
        let payload = if all {
            json!({"select_all":true,"path_prefix":prefix,"include_confirmed":confirmed()})
        } else {
            json!({"media_ids":ids})
        };
        body.set(payload);
        pending.set(kind);
    });
    rsx! {document::Title{"Missing files · Omoide"}MaintenanceNav{}section{class:"page",h1{"Missing Media Review"}p{"Review missing files before removing library records, or clear their missing status after restoring the files."}
        for task in events.snapshot.read().active.iter().filter(|t|t.task_type=="clean_missing_files"){p{role:"status","Cleanup in progress: {task.processed}/{task.total}."}}
        div{class:"library-toolbar",TextField{id:"missing-prefix",label:"Path prefix",value:path(),oninput:move |v|path.set(v)}Switch{label:"Include confirmed missing",checked:confirmed(),onchange:move |v|confirmed.set(v)}Button{variant:ButtonVariant::Quiet,onclick:move |_|revision+=1,"Refresh missing files"}}
        section{class:"review-stats",p{"{total} missing items · {selected.read().len()} selected"}if !state.summary.is_empty(){h2{"Top folders with missing files"}div{class:"library-toolbar",for entry in state.summary{Button{variant:ButtonVariant::Quiet,onclick:{let folder=entry.folder.clone();move |_|path.set(folder.clone())},"{entry.folder} ({entry.count})"}}}}}
        if !config.presentation_mode{div{class:"library-toolbar",Button{variant:ButtonVariant::Quiet,disabled:ids.is_empty(),onclick:{let ids=ids.clone();move |_|selected.set(ids.clone())},"Select visible"}Button{variant:ButtonVariant::Quiet,disabled:selected.read().is_empty(),onclick:move |_|selected.set(vec![]),"Clear selection"}for (kind,all,label) in [("confirm",false,"Confirm selected"),("reset",false,"Mark selected as found"),("confirm",true,"Confirm all filtered"),("reset",true,"Clear all filtered")]{Button{variant:if kind=="confirm"{ButtonVariant::Danger}else{ButtonVariant::Secondary},disabled:if all{total==0}else{selected.read().is_empty()},onclick:move |_|request.call((kind.into(),all)),"{label}"}}}}
        if !notice().is_empty(){p{role:"status","{notice}"}}
        InfiniteList{item_count:state.items.len(),has_more:pager.has_more(),loading:state.loading,error:state.error,cursor_key:pager.cursor_key(),automatic:false,onloadmore:move |_|pager.more(),div{class:"review-table-wrap",table{class:"review-table",thead{tr{th{label{input{r#type:"checkbox",aria_label:"Select all visible missing files",disabled:config.presentation_mode,checked:!ids.is_empty() && selected.read().len()==ids.len(),onchange:{let ids=ids.clone();move |_|{if selected.read().len()==ids.len(){selected.set(vec![]);}else{selected.set(ids.clone());}}}}}}th{"Preview"}th{"File"}th{"Folder"}th{"Size"}th{"Missing since"}}}tbody{for item in state.items{tr{key:"{item.id}","data-file-id":"{item.id}",td{input{r#type:"checkbox",aria_label:format!("Select {}",item.filename),disabled:config.presentation_mode,checked:selected.read().contains(&item.id),onchange:move |_|toggle(selected,item.id)}}td{img{src:thumbnail_url(item.thumbnail_path.as_deref().unwrap_or(&format!("{}.jpg",item.id))),alt:item.filename.clone(),loading:"lazy"}}td{"{item.filename}" if item.missing_confirmed{span{class:"ui-chip","Confirmed"}}}td{"{item.parent_directory}"}td{"{bytes(item.size)}"}td{{item.missing_since.map(|d|d.0.format("%Y-%m-%d %H:%M UTC").to_string()).unwrap_or_else(||"Unknown".into())}}}}}}}
        }
        ActionDialog{open:!pending().is_empty(),title:if pending()=="confirm"{"Remove missing records?"}else{"Clear missing status?"},path:format!("/api/missing/{}",pending()),method:Method::Post,body:Some(body()),destructive:pending()=="confirm",onclose:move |_|pending.set(String::new()),ondone:move |value:Value|{if pending()=="confirm" && value["deleted"].as_i64().unwrap_or_default()>0{invalidate.call(());}notice.set(if pending()=="confirm"{format!("Removed {} media records.",value["deleted"].as_i64().unwrap_or_default())}else{format!("Cleared missing status for {} items.",value["cleared"].as_i64().unwrap_or_default())});selected.set(vec![]);revision+=1;},p{if pending()=="confirm"{"Remove the matching missing-file records from the library? This cannot be undone."}else{"Treat the matching items as found again? Their missing flags will be cleared."}}}
    }}
}
#[component]
pub fn BrokenPage() -> Element {
    let config = use_context::<RuntimeConfig>();
    let api = use_context::<ApiClient>();
    let mut selected = use_signal(Vec::<i64>::new);
    let pager = use_paged::<BrokenMediaItem>("/api/broken".into(), Query::default(), 0);
    let state = (pager.state)();
    let ids = state.items.iter().map(|v| v.id).collect::<Vec<_>>();
    let total = state.total.unwrap_or_default();
    let size = state.items.iter().map(|v| v.size).sum();
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let mut notice = use_signal(String::new);
    let retry = use_callback(move |all: bool| {
        if config.presentation_mode || *busy.peek() {
            return;
        }
        let payload = if all {
            json!({"select_all":true})
        } else {
            if selected.peek().is_empty() {
                return;
            }
            json!({"media_ids":selected()})
        };
        busy.set(true);
        error.set(None);
        notice.set(String::new());
        spawn(async move {
            let mut retried = 0;
            let mut cleared = 0;
            let mut broken = 0;
            let result = loop {
                match api
                    .action(Method::Post, "/api/broken/retry", Some(payload.clone()))
                    .await
                {
                    Ok(value) => {
                        retried += value["retried"].as_i64().unwrap_or_default();
                        let recovered = value["cleared"].as_i64().unwrap_or_default();
                        cleared += recovered;
                        broken += value["still_broken"].as_i64().unwrap_or_default();
                        if value["remaining"].as_i64().unwrap_or_default() == 0 || recovered == 0 {
                            break Ok(());
                        }
                    }
                    Err(e) => break Err(e),
                }
            };
            busy.set(false);
            match result {
                Ok(()) => {
                    selected.set(vec![]);
                    pager.reload();
                    notice.set(format!(
                        "Retried {retried} items: {cleared} recovered, {broken} still broken."
                    ));
                }
                Err(e) => error.set(Some(e.message)),
            }
        });
    });
    rsx! {document::Title{"Broken media · Omoide"}MaintenanceNav{}section{class:"page",h1{"Broken Media"}p{"These files could not be processed. Review the error, retry processing, or remove their files/records."}
        fieldset{class:"action-fields",disabled:busy(),ResolveToolbar{path:"/api/broken/resolve",filters:json!({}),selected,total,visible:ids.clone(),shown_size:size,onresolved:move |value:Value|{notice.set(format!("{} items processed.",value["removed"].as_i64().unwrap_or_default()));pager.reload();}}
            if !config.presentation_mode{div{class:"library-toolbar",Button{variant:ButtonVariant::Secondary,disabled:selected.read().is_empty(),onclick:move |_|retry.call(false),"Retry selected"}Button{variant:ButtonVariant::Secondary,disabled:total==0,onclick:move |_|retry.call(true),"Retry all broken"}}}
        }
        if busy(){p{role:"status","Retrying broken media…"}}if let Some(e)=error(){p{role:"alert","{e}"}}if !notice().is_empty(){p{role:"status","{notice}"}}
        if state.initialized && state.items.is_empty(){p{"No broken media found. All files processed successfully."}}
        InfiniteList{item_count:state.items.len(),has_more:pager.has_more(),loading:state.loading,error:state.error,cursor_key:pager.cursor_key(),automatic:false,onloadmore:move |_|pager.more(),div{class:"review-table-wrap",table{class:"review-table",thead{tr{th{"Select"}th{"Preview"}th{"File"}th{"Folder"}th{"Size"}th{"Error"}}}tbody{for item in state.items{tr{key:"{item.id}","data-file-id":"{item.id}",td{input{r#type:"checkbox",aria_label:format!("Select {}",item.filename),disabled:busy() || config.presentation_mode,checked:selected.read().contains(&item.id),onchange:move |_|toggle(selected,item.id)}}td{img{src:thumbnail_url(item.thumbnail_path.as_deref().unwrap_or(&format!("{}.jpg",item.id))),alt:item.filename.clone(),loading:"lazy"}}td{"{item.filename}"}td{"{item.parent_directory}"}td{"{bytes(item.size)}"}td{class:"processing-error","{item.processing_error}"}}}}}}}
    }}
}
