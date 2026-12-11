use super::{
    faces::FaceManager,
    faces::{PersonChooser, PersonOption},
    graph::PersonGraph,
    tags::{FilterPicker, TagsEditor},
    timeline::PersonTimeline,
};
use crate::{
    actions::ActionDialog,
    api::{ApiClient, Method, Query, RequestAbort},
    config::RuntimeConfig,
    data::PagedMedia,
    interop::thumbnail_url,
    routes::Route,
    search::use_search_store,
    ui::{Button, ButtonVariant, Choice, Tabs, TextField},
};
use dioxus::prelude::*;
use omoide_types::{PersonDetail, SimilarPerson};
use serde_json::json;
#[component]
pub fn PersonDetailPage(id: String) -> Element {
    let config = use_context::<RuntimeConfig>();
    if !config.enable_people {
        return rsx! {section{class:"page",h1{"People disabled!"}}};
    }
    match id.parse::<i64>() {
        Ok(id) => rsx! {for key in [id]{PersonDetailRoute{key:"{key}",id}}},
        Err(_) => rsx! {section{class:"page",h1{"Person"}p{role:"alert","Invalid person ID."}}},
    }
}
#[component]
fn PersonDetailRoute(id: i64) -> Element {
    let api = use_context::<ApiClient>();
    let config = use_context::<RuntimeConfig>();
    let nav = use_navigator();
    let mut store = use_search_store();
    let events = crate::tasks::use_task_events(true);
    let mut revision = use_signal(|| 0_u64);
    let mut detail = use_resource(move || {
        let _ = revision();
        let _ = events
            .snapshot
            .read()
            .version(&["process_media", "cluster_persons"]);
        async move {
            let abort = RequestAbort::new();
            api.get::<PersonDetail>(
                &format!("/api/person/{id}"),
                Query::default(),
                abort.signal(),
            )
            .await
        }
    });
    let settings = use_resource(move || async move {
        if config.presentation_mode {
            return None;
        }
        let abort = RequestAbort::new();
        api.home_settings(abort.signal()).await.ok()
    });
    let can_export = settings()
        .flatten()
        .is_some_and(|s| !s.general.is_docker && !s.general.presentation_mode);
    let mut name = use_signal(String::new);
    use_effect(move || {
        if let Some(Ok(person)) = detail() {
            name.set(person.name.unwrap_or_default());
        }
    });
    let mut tab = use_signal(|| "media".to_owned());
    let mut face_tab = use_signal(|| "confirmed".to_owned());
    let mut pinned = use_signal(|| None::<i64>);
    let mut action = use_signal(String::new);
    let mut target = use_signal(|| None::<i64>);
    // The merge picker shows portraits (U6); the request still sends an id.
    let mut merge_choice = use_signal(|| None::<PersonOption>);
    use_effect(move || target.set(merge_choice().map(|c| c.id)));
    let mut destination = use_signal(String::new);
    let mut mode = use_signal(|| "copy".to_owned());
    let mut acknowledged = use_signal(|| false);
    let mut task = use_signal(|| None::<String>);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let mut notice = use_signal(|| None::<String>);
    let perform = use_callback(move |kind: String| {
        if busy() || config.presentation_mode {
            return;
        }
        busy.set(true);
        error.set(None);
        let (method, path, body) = match kind.as_str() {
            "rename" => (
                Method::Patch,
                format!("/api/person/{id}"),
                Some(json!({"name":name().trim()})),
            ),
            "favorite" => {
                let current = detail
                    .peek()
                    .as_ref()
                    .and_then(|r| r.as_ref().ok())
                    .is_some_and(|p| p.is_favorite);
                (
                    Method::Patch,
                    format!("/api/person/{id}/favorite"),
                    Some(json!({"is_favorite":!current})),
                )
            }
            _ => (
                Method::Post,
                format!("/api/person/{id}/profile_face/auto"),
                None,
            ),
        };
        spawn(async move {
            let result = api.action(method, &path, body).await;
            busy.set(false);
            match result {
                Ok(_) => {
                    if kind == "favorite" {
                        store.person_favorites.write().remove(&id);
                    }
                    revision += 1;
                    notice.set(Some("Person updated.".into()));
                }
                Err(e) => error.set(Some(e.message)),
            }
        });
    });
    let task_read = use_resource(move || {
        let task = task();
        async move {
            let Some(task) = task else {
                return Ok(None);
            };
            loop {
                let abort = RequestAbort::new();
                let status = api.task(&task, abort.signal()).await?;
                if !matches!(
                    status.status,
                    omoide_types::TaskStatus::Pending | omoide_types::TaskStatus::Running
                ) {
                    return Ok::<_, crate::api::ApiError>(Some(status));
                }
                #[cfg(target_arch = "wasm32")]
                gloo_timers::future::TimeoutFuture::new(1500).await;
                #[cfg(not(target_arch = "wasm32"))]
                std::future::pending::<()>().await;
            }
        }
    });
    let (method, path, body) = match action().as_str() {
        "delete" => (Method::Delete, format!("/api/person/{id}"), None),
        "merge" => (
            Method::Post,
            "/api/person/merge".into(),
            Some(json!({"source_id":id,"target_id":target()})),
        ),
        _ => (
            Method::Post,
            format!("/api/person/{id}/export-media"),
            Some(json!({"destination_path":destination().trim(),"mode":mode()})),
        ),
    };
    rsx! {document::Title{"Person · Omoide"}section{class:"page person-detail",
        if detail.pending(){p{role:"status","Loading person…"}}
        if let Some(Err(e))=detail(){p{role:"alert","{e}"}Button{onclick:move |_|detail.restart(),"Retry person"}}
        if let Some(e)=error(){p{role:"alert","{e}"}}
        if let Some(text)=notice(){p{role:"status","{text}"}}
        if let Some(Ok(Some(status)))=task_read(){p{role:"status","Media export: {status.status:?} · {status.processed} processed"}}
        if let Some(Err(e))=task_read(){p{role:"alert","Export status: {e}"}}
        if let Some(Ok(person))=detail(){
            header{class:"person-hero",if let Some(face)=person.profile_face.clone(){img{src:thumbnail_url(&face.thumbnail_path),alt:person.name.clone().unwrap_or_else(||"Profile".into())}}
                div{h1{{person.name.clone().unwrap_or_else(||"Unnamed Person".into())}}p{"{person.appearance_count} appearances found"}
                    if !config.presentation_mode{div{class:"library-toolbar",Button{disabled:busy(),variant:ButtonVariant::Secondary,onclick:move |_|perform.call("favorite".into()),if person.is_favorite{"Remove person from favorites"}else{"Add person to favorites"}}
                        Button{disabled:busy(),variant:ButtonVariant::Secondary,onclick:move |_|perform.call("auto".into()),"Auto Profile"}
                        Button{disabled:busy(),variant:ButtonVariant::Secondary,onclick:move |_|{merge_choice.set(None);action.set("merge".into());},"Merge into…"}
                        Button{disabled:busy(),variant:ButtonVariant::Danger,onclick:move |_|action.set("delete".into()),"Delete person"}
                        if can_export{Button{disabled:task().is_some() && task_read.pending(),onclick:move |_|{destination.set(String::new());mode.set("copy".into());acknowledged.set(false);action.set("export".into());},"Export / Copy media"}}
                    }}
                }
            }
            if !config.presentation_mode{form{class:"library-toolbar",onsubmit:move |e|{e.prevent_default();perform.call("rename".into());},TextField{id:"person-name",label:"Person name",value:name(),disabled:busy(),oninput:move |v|name.set(v)}Button{kind:"submit",loading:busy(),"Save person"}}}
            Tabs{id:"person-tabs",label:"Person content tabs",selected:tab(),options:vec![Choice::new("media",format!("Media Appearances ({})",person.appearance_count)),Choice::new("faces","Faces"),Choice::new("similar","Similar People"),Choice::new("graph","Relationship Graph"),Choice::new("timeline","Timeline"),Choice::new("tags","Tags")],onchange:move |v|{pinned.set(None);tab.set(v);}}
            div{class:"person-tab",role:"tabpanel",match tab().as_str(){
                "faces"=>rsx!{Tabs{id:"face-tabs",label:"Face tabs",selected:face_tab(),options:vec![Choice::new("confirmed","Confirmed"),Choice::new("suggested","Suggested")],onchange:move |v|face_tab.set(v)}if pinned().is_some(){Button{variant:ButtonVariant::Quiet,onclick:move |_|pinned.set(None),"Clear pinned media"}}for face_key in [face_tab()]{FaceManager{key:"{face_key}",person_id:Some(id),suggested:face_tab()=="suggested",revision:revision(),pinned_media:pinned(),onchanged:move |_|revision+=1}}},
                "similar"=>rsx!{SimilarPeople{id,threshold:settings().flatten().map(|s|s.face_recognition.person_merge_percent_similarity as f64),name:person.name.clone().filter(|n|!n.trim().is_empty()).unwrap_or_else(||"this person".into()),revision:revision(),onchanged:move |_|revision+=1}},
                "graph"=>rsx!{PersonGraph{id,revision:revision()}},
                "timeline"=>rsx!{PersonTimeline{id,revision:revision(),onchanged:move |_|revision+=1,onjump:move |media|{pinned.set(Some(media));face_tab.set("confirmed".into());tab.set("faces".into());}}},
                "tags"=>rsx!{TagsEditor{owner:"person",id,tags:person.tags,onchange:move |_|revision+=1}},
                _=>rsx!{PersonMedia{id,revision:revision()}},
            }}
        }
        ActionDialog{open:!action().is_empty(),title:match action().as_str(){"delete"=>"Delete person?","merge"=>"Merge person",_=>"Export person media"},method,path,body,destructive:action()=="delete" || action()=="merge" || mode()=="move",valid:match action().as_str(){"merge"=>target().is_some(),"export"=>!destination.read().trim().is_empty() && (mode()=="copy" || acknowledged()),_=>true},onclose:move |_|action.set(String::new()),ondone:move |value:serde_json::Value|{
            if action()=="delete"{store.person_favorites.write().remove(&id);nav.replace(Route::People{});}else if action()=="merge"{if let Some(id)=target(){nav.replace(Route::PersonDetail{id:id.to_string()});}}else{task.set(value["id"].as_str().map(str::to_owned));notice.set(Some("Media export started. Progress is available under Tasks.".into()));events.refresh();}revision+=1;
        },
            if action()=="merge"{PersonChooser{choice:merge_choice,exclude:Some(id)}p{if let Some(c)=merge_choice(){"Merge this person into {c.name}. Faces and media move to {c.name}; this cannot be undone."}else{"Choose the person to merge this one into."}}}
            else if action()=="export"{TextField{id:"export-destination",label:"Destination folder",value:destination(),oninput:move |v|destination.set(v)}crate::ui::DirectoryPickerButton{disabled:busy(),onselect:move |v|destination.set(v)}label{input{r#type:"radio",name:"export-mode",checked:mode()=="copy",onchange:move |_|{mode.set("copy".into());acknowledged.set(false);}}"Copy media"}label{input{r#type:"radio",name:"export-mode",checked:mode()=="move",onchange:move |_|mode.set("move".into())}"Move media"}if mode()=="move"{label{input{r#type:"checkbox",checked:acknowledged(),onchange:move |e|acknowledged.set(e.checked())}"Move the original files to this folder."}}}
            else{p{"Delete this person? Faces will be detached and media files kept. This cannot be undone."}}
        }
    }}
}
#[component]
fn PersonMedia(id: i64, revision: u64) -> Element {
    let mut expanded = use_signal(|| false);
    let people = use_signal(Vec::<Choice>::new);
    let tags = use_signal(Vec::<Choice>::new);
    let query = people()
        .iter()
        .fold(Query::default(), |q, p| q.push("with_person_ids", &p.value));
    let query = tags().iter().fold(query, |q, t| q.push("tags", &t.value));
    let count = people.read().len() + tags.read().len();
    rsx! {PagedMedia{path:format!("/api/person/{id}/media-appearances"),query,revision,person_id:Some(id),
        toolbar:rsx!{button{r#type:"button",class:"ui-button secondary",aria_expanded:expanded().to_string(),aria_controls:"person-media-filters",onclick:move |_|expanded.toggle(),"Filters ({count})" span{class:if expanded(){"filter-chevron expanded"}else{"filter-chevron"},crate::ui::Icon{kind:crate::ui::IconKind::ChevronRight}}}},
        filters:rsx!{div{id:"person-media-filters",hidden:!expanded(),class:"person-media-filters",FilterPicker{label:"Also including",kind:"person",selected:people,exclude:Some(id)}FilterPicker{label:"Filter by tags",kind:"tag",selected:tags}}}
    }}
}
#[component]
fn SimilarPeople(
    id: i64,
    name: String,
    threshold: Option<f64>,
    revision: u64,
    onchanged: EventHandler<()>,
) -> Element {
    let api = use_context::<ApiClient>();
    let config = use_context::<RuntimeConfig>();
    let mut refresh = use_signal(|| 0_u64);
    let data = use_resource(use_reactive((&id, &revision), move |(id, revision)| {
        let _ = refresh();
        async move {
            let _ = revision;
            let abort = RequestAbort::new();
            api.get::<Vec<SimilarPerson>>(
                &format!("/api/person/{id}/similarities"),
                Query::default(),
                abort.signal(),
            )
            .await
        }
    }));
    let mut selected = use_signal(Vec::<i64>::new);
    let mut action = use_signal(String::new);
    let mut frozen = use_signal(Vec::<i64>::new);
    let mut notice = use_signal(|| None::<String>);
    let mut matches = use_signal(Vec::<SimilarPerson>::new);
    let mut merge_threshold = use_signal(|| 0.0_f64);
    let count = selected.read().len();
    let close_matches = data()
        .and_then(Result::ok)
        .unwrap_or_default()
        .into_iter()
        .filter(|p| threshold.is_some_and(|t| p.similarity >= t))
        .collect::<Vec<_>>();
    let close_count = close_matches.len();
    rsx! {Button{variant:ButtonVariant::Quiet,onclick:move |_|refresh+=1,"Refresh similar people"}
        if data.pending(){p{role:"status","Loading similar people…"}}
        if let Some(Err(e))=data(){p{role:"alert","{e}"}}
        if let Some(text)=notice(){p{role:"status","{text}"}}
        // Comparison cards (U6): portrait, name and similarity, the whole
        // card selects. Merging is a separate, confirmed action.
        if let Some(Ok(items))=data(){if items.is_empty(){p{"No similar people found yet."}}div{class:"similar-grid",for item in items{SimilarCard{key:"{item.id}",item:item.clone(),selectable:!config.presentation_mode,selected:selected.read().contains(&item.id),ontoggle:move |id|super::toggle(&mut selected,id)}}}}
        if !config.presentation_mode{div{class:"library-toolbar merge-bar",
            Button{variant:ButtonVariant::Danger,disabled:count==0,onclick:move |_|{frozen.set(selected());action.set("merge-multiple".into());},if count==0{"Select people to merge"}else if count==1{"Merge 1 person into {name}…"}else{"Merge {count} people into {name}…"}}
            Button{variant:ButtonVariant::Secondary,disabled:threshold.is_none() || data.pending() || close_count==0,onclick:move |_|{
                frozen.set(close_matches.iter().map(|p|p.id).collect());matches.set(close_matches.clone());merge_threshold.set(threshold.unwrap_or_default());action.set("merge-similar".into());},"Merge all close matches…"}
            if let Some(t)=threshold{span{class:"merge-hint","Close matches: at least {t}% similarity ({close_count} people)."}}else{span{role:"status","Loading merge threshold..."}}
        }}
        ActionDialog{open:!action().is_empty(),title:"Merge similar people?",method:Method::Post,path:format!("/api/person/{id}/merge-multiple"),body:Some(json!({"source_ids":frozen()})),destructive:true,onclose:move |_|action.set(String::new()),ondone:move |value:serde_json::Value|{notice.set(Some(format!("Merged {} people; {} skipped.",value["merged_ids"].as_array().map_or(0,Vec::len),value["skipped_ids"].as_array().map_or(0,Vec::len))));selected.set(vec![]);refresh+=1;onchanged.call(());},p{if action()=="merge-multiple"{"Merge {frozen.read().len()} people into {name}? Their faces and media move to {name}. This cannot be undone."}else{"Merge these {frozen.read().len()} close matches (at least {merge_threshold}% similarity) into {name}? Their faces and media move to {name} and their separate person records are removed. This cannot be undone."}}
            if action()=="merge-similar"{ul{for person in matches(){li{key:"{person.id}",{format!("{} - {:.2}%",person.name.clone().filter(|n|!n.trim().is_empty()).unwrap_or_else(||format!("Unnamed #{}",person.id)),person.similarity)}}}}p{"Only the people listed here will be merged. Review their portraits before confirming."}}
        }
    }
}

#[component]
fn SimilarCard(
    item: SimilarPerson,
    selectable: bool,
    selected: bool,
    ontoggle: EventHandler<i64>,
) -> Element {
    let named = item.name.as_deref().is_some_and(|n| !n.trim().is_empty());
    let label = item
        .name
        .clone()
        .filter(|_| named)
        .unwrap_or_else(|| format!("Unnamed #{}", item.id));
    let percent = item.similarity.clamp(0.0, 100.0);
    let id = item.id;
    let body = rsx! {
        if let Some(thumb)=item.thumbnail.clone(){img{src:thumbnail_url(&thumb),alt:"",loading:"lazy"}}else{span{class:"similar-blank",aria_hidden:"true"}}
        span{class:"similar-text",
            strong{class:if named{""}else{"unnamed"},"{label}"}
            span{class:"similar-meter",aria_hidden:"true",span{style:"width:{percent:.0}%"}}
            span{class:"similar-score","{item.similarity:.1}% similar"}
        }
    };
    rsx! {article{class:if selected{"similar-card selected"}else{"similar-card"},"data-person-id":"{id}",
        if selectable{button{r#type:"button",class:"similar-pick",role:"checkbox",aria_checked:selected.to_string(),aria_label:format!("Select similar person {}",id),onclick:move |_|ontoggle.call(id),{body}}}
        else{div{class:"similar-pick",{body}}}
        Link{class:"similar-open",to:Route::PersonDetail{id:id.to_string()},aria_label:format!("Open {label}"),"Open"}
    }}
}
