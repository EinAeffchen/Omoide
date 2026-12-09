use super::{MaintenanceNav, ReviewTile, bytes};
use crate::{
    actions::ActionDialog,
    api::{Method, Query},
    config::RuntimeConfig,
    data::{use_paged, use_read},
    library::{preference, save_preference},
    ui::{Button, ButtonVariant, Choice, InfiniteList, Select},
};
use dioxus::prelude::*;
use omoide_types::{DuplicateGroup, DuplicateStats};
use serde_json::json;

#[component]
pub fn DuplicatesPage() -> Element {
    let events = crate::tasks::use_task_events(true);
    let mut revision = use_signal(|| 0_u64);
    let version = revision()
        + events
            .snapshot
            .read()
            .version(&["find_duplicates", "generate_hashes"]);
    let mut sort = use_signal(|| {
        preference("duplicatesSortBy")
            .filter(|v| ["count", "size"].contains(&v.as_str()))
            .unwrap_or_else(|| "count".into())
    });
    let mut media_type = use_signal(|| {
        preference("duplicatesMediaType")
            .filter(|v| ["", "image", "video"].contains(&v.as_str()))
            .unwrap_or_default()
    });
    let mut minimum = use_signal(|| 2_i64);
    let pager = use_paged::<DuplicateGroup>(
        "/api/duplicates".into(),
        Query::default()
            .push("limit", 10)
            .push("sort_by", sort())
            .push("media_type", media_type())
            .push("min_count", minimum()),
        version,
    );
    let state = (pager.state)();
    let mut notice = use_signal(String::new);
    let mut stats =
        use_read::<DuplicateStats>("/api/duplicates/stats".into(), Query::default(), version);
    rsx! {document::Title{"Duplicates · Omoide"}MaintenanceNav{}section{class:"page review-page",h1{"Potential Duplicates"}p{"Start duplicate detection from Tasks & Processing. This list refreshes when a run completes."}
        for task in events.snapshot.read().active.iter().filter(|t|["find_duplicates","generate_hashes"].contains(&t.task_type.as_str())){p{role:"status","{task.task_type}: {task.processed}/{task.total}"}}
        if let Some(Err(e))=stats(){div{role:"alert",p{"{e}"}Button{variant:ButtonVariant::Secondary,onclick:move |_|stats.restart(),"Retry statistics"}}}
        if let Some(Ok(stats))=stats(){section{class:"review-stats",aria_label:"Duplicate statistics",p{"{stats.total_groups} groups · {stats.total_items} files · {bytes(stats.total_size_bytes)} total · {bytes(stats.total_reclaimable_bytes)} reclaimable"}div{class:"library-toolbar",for kind in stats.type_breakdown{p{"{kind.r#type:?}: {kind.groups} groups, {kind.items} files"}}}details{summary{"Top folders"}ul{for folder in stats.top_folders{li{"{folder.folder} · {folder.groups} groups · {folder.items} files · {bytes(folder.size_bytes)}"}}}}}}
        div{class:"library-toolbar",Select{id:"duplicates-sort",label:"Sort duplicates",value:sort(),options:vec![Choice::new("count","Most files"),Choice::new("size","Largest total size")],onchange:move |v:String|{save_preference("duplicatesSortBy",&v);sort.set(v);}}Select{id:"duplicates-type",label:"Media type",value:media_type(),options:vec![Choice::new("","All"),Choice::new("image","Images"),Choice::new("video","Videos")],onchange:move |v:String|{save_preference("duplicatesMediaType",&v);media_type.set(v);}}Select{id:"duplicates-count",label:"Minimum group size",value:minimum().to_string(),options:(2..=5).map(|v|Choice::new(v.to_string(),v.to_string())).collect(),onchange:move |v:String|{if let Ok(v)=v.parse(){minimum.set(v);}}}Button{variant:ButtonVariant::Quiet,disabled:state.loading,onclick:move |_|revision+=1,"Refresh duplicates"}}
        if !notice().is_empty(){p{role:"status","{notice}"}}
        if state.initialized && state.items.is_empty(){p{"No duplicate groups match these filters."}}
        InfiniteList{item_count:state.items.len(),has_more:pager.has_more(),loading:state.loading,error:state.error,cursor_key:pager.cursor_key(),onloadmore:move |_|pager.more(),for group in state.items{DuplicateGroupCard{key:"{group.group_id}",group,onresolved:move |value:serde_json::Value|{let skipped=value["skipped_read_only"].as_i64().unwrap_or_default();notice.set(if skipped>0{format!("{skipped} read-only files were skipped.")}else{"Duplicate group resolved.".into()});revision+=1;}}}}
    }}
}
#[component]
fn DuplicateGroupCard(
    group: DuplicateGroup,
    onresolved: EventHandler<serde_json::Value>,
) -> Element {
    let config = use_context::<RuntimeConfig>();
    let invalidate = super::use_invalidate_media();
    let id = group.group_id;
    let mut master = use_signal(|| group.items.first().map(|v| v.id));
    let mut action = use_signal(String::new);
    let mut frozen_master = use_signal(|| None::<i64>);
    let mut frozen_action = use_signal(String::new);
    let mut notice = use_signal(String::new);
    use_effect(use_reactive((&group,), move |(group,)| {
        if !group.items.iter().any(|v| Some(v.id) == *master.peek()) {
            master.set(group.items.first().map(|v| v.id));
        }
    }));
    let ids = group.items.iter().map(|v| v.id).collect::<Vec<_>>();
    rsx! {section{class:"duplicate-group",aria_label:format!("Duplicate group {id}"),h2{"Group {id} ({group.items.len()} items)"}
            if !config.presentation_mode{div{class:"library-toolbar",for (key,label) in [("DELETE_FILES","Keep Master, Delete Rest (Files)"),("DELETE_RECORDS","Keep Master, Delete Rest (Records)"),("BLACKLIST_RECORDS","Keep Master, Blacklist Rest"),("MARK_NOT_DUPLICATE","Keep All, Not Duplicates")]{Button{variant:if key=="DELETE_FILES"{ButtonVariant::Danger}else{ButtonVariant::Secondary},disabled:group.items.is_empty(),onclick:move |_|{frozen_master.set(master());frozen_action.set(key.into());action.set(key.into());},"{label}"}}}}
            if !notice().is_empty(){p{role:"status","{notice}"}}
            div{class:"review-grid",for media in group.items{ReviewTile{key:"{media.id}",media:media.clone(),selected:master()==Some(media.id),ontoggle:move |id|master.set(Some(id)),radio_group:Some(format!("master-{id}")),ids:ids.clone(),caption:format!("{}×{} · {}",media.width.unwrap_or_default(),media.height.unwrap_or_default(),bytes(media.size.unwrap_or_default()))}}}
            ActionDialog{open:!action().is_empty(),title:"Resolve duplicate group?",path:"/api/duplicates/resolve",method:Method::Post,body:Some(json!({"group_id":id,"action":frozen_action(),"master_media_id":if frozen_action()=="MARK_NOT_DUPLICATE"{None}else{frozen_master()}})),valid:frozen_action()=="MARK_NOT_DUPLICATE" || frozen_master().is_some(),destructive:frozen_action()!="MARK_NOT_DUPLICATE",onclose:move |_|action.set(String::new()),ondone:move |value:serde_json::Value|{let skipped=value["skipped_read_only"].as_i64().unwrap_or_default();if skipped>0{notice.set(format!("{skipped} read-only files were skipped."));}
    if frozen_action()!="MARK_NOT_DUPLICATE"{invalidate.call(());}onresolved.call(value);},
                if frozen_action()=="MARK_NOT_DUPLICATE"{p{"Keep every file and remember that this group is not duplicates?"}}else{p{"Keep master media {frozen_master().unwrap_or_default()}."}p{match frozen_action().as_str(){"DELETE_FILES"=>"Permanently delete the other writable files and their records. Read-only files are skipped.","DELETE_RECORDS"=>"Remove the other records. Files stay on disk and may be imported again.",_=>"Remove the other records and blacklist their paths. Files stay on disk."}}p{"This cannot be undone."}}
            }
        }}
}
