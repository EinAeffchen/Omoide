use super::{MaintenanceNav, ReviewTile, bytes};
use crate::{
    actions::ActionDialog,
    api::{Method, Query},
    config::RuntimeConfig,
    data::{use_paged, use_read},
    library::{duration_label, preference, save_preference},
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
    let mut minimum = crate::history::use_view_signal("minimum", || 2_i64);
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
    rsx! {document::Title{{crate::i18n::t("Duplicates · Omoide")}}MaintenanceNav{}section{class:"page review-page",h1{{crate::i18n::t("Potential Duplicates")}}p{{crate::i18n::t("Start duplicate detection from Tasks & Processing. This list refreshes when a run completes.")}}
        for task in events.snapshot.read().active.iter().filter(|t|["find_duplicates","generate_hashes"].contains(&t.task_type.as_str())){p{role:"status","{task.task_type}: {task.processed}/{task.total}"}}
        if let Some(Err(e))=stats(){div{role:"alert",p{"{e}"}Button{variant:ButtonVariant::Secondary,onclick:move |_|stats.restart(),{crate::i18n::t("Retry statistics")}}}}
        if let Some(Ok(stats))=stats(){section{class:"review-stats",aria_label:crate::i18n::t("Duplicate statistics"),p{{crate::i18n::tr("{0} groups · {1} files · {2} total · {3} reclaimable", &[("0", format!("{:}", stats.total_groups)), ("1", format!("{:}", stats.total_items)), ("2", bytes(stats.total_size_bytes).to_string()), ("3", bytes(stats.total_reclaimable_bytes).to_string())])}}div{class:"library-toolbar",for kind in stats.type_breakdown{p{{crate::i18n::tr("{0}: {1} groups, {2} files", &[("0", format!("{:?}", kind.r#type)), ("1", format!("{:}", kind.groups)), ("2", format!("{:}", kind.items))])}}}}details{summary{{crate::i18n::t("Top folders")}}ul{for folder in stats.top_folders{li{{crate::i18n::tr("{0} · {1} groups · {2} files · {3}", &[("0", folder.folder.to_string()), ("1", format!("{:}", folder.groups)), ("2", format!("{:}", folder.items)), ("3", bytes(folder.size_bytes).to_string())])}}}}}}}
        div{class:"library-toolbar",Select{id:"duplicates-sort",label:crate::i18n::t("Sort duplicates"),value:sort(),options:vec![Choice::new("count",crate::i18n::t("Most files")),Choice::new("size",crate::i18n::t("Largest total size"))],onchange:move |v:String|{save_preference("duplicatesSortBy",&v);sort.set(v);}}Select{id:"duplicates-type",label:crate::i18n::t("Media type"),value:media_type(),options:vec![Choice::new("",crate::i18n::t("All")),Choice::new("image",crate::i18n::t("Images")),Choice::new("video",crate::i18n::t("Videos"))],onchange:move |v:String|{save_preference("duplicatesMediaType",&v);media_type.set(v);}}Select{id:"duplicates-count",label:crate::i18n::t("Minimum group size"),value:minimum().to_string(),options:(2..=5).map(|v|Choice::new(v.to_string(),v.to_string())).collect(),onchange:move |v:String|{if let Ok(v)=v.parse(){minimum.set(v);}}}Button{variant:ButtonVariant::Quiet,disabled:state.loading,onclick:move |_|revision+=1,{crate::i18n::t("Refresh duplicates")}}}
        if !notice().is_empty(){p{role:"status","{notice}"}}
        if state.initialized && state.items.is_empty(){p{{crate::i18n::t("No duplicate groups match these filters.")}}}
        InfiniteList{item_count:state.items.len(),has_more:pager.has_more(),loading:state.loading,error:state.error,cursor_key:pager.cursor_key(),onloadmore:move |_|pager.more(),for group in state.items{DuplicateGroupCard{key:"{group.group_id}",group,onresolved:move |value:serde_json::Value|{notice.set(resolve_notice(&value).unwrap_or_else(||crate::i18n::t("Duplicate group resolved.")));revision+=1;}}}}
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
    rsx! {section{class:"duplicate-group",aria_label:crate::i18n::tr("Duplicate group {0}", &[("0", format!("{:}", id))]),h2{{crate::i18n::tr("Group {0} ({1} items)", &[("0", format!("{:}", id)), ("1", format!("{:}", group.items.len()))])}}
            if !config.presentation_mode{div{class:"library-toolbar",for (key,label) in [("DELETE_FILES",{crate::i18n::t("Keep Master, Delete Rest (Files)")}),("DELETE_RECORDS",{crate::i18n::t("Keep Master, Delete Rest (Records)")}),("BLACKLIST_RECORDS",{crate::i18n::t("Keep Master, Blacklist Rest")}),("MARK_NOT_DUPLICATE",{crate::i18n::t("Keep All, Not Duplicates")})]{Button{variant:if key=="DELETE_FILES"{ButtonVariant::Danger}else{ButtonVariant::Secondary},disabled:group.items.is_empty(),onclick:move |_|{frozen_master.set(master());frozen_action.set(key.into());action.set(key.into());},"{label}"}}}}
            if !notice().is_empty(){p{role:"status","{notice}"}}
            div{class:"review-grid",for media in group.items{ReviewTile{key:"{media.id}",media:media.clone(),selected:master()==Some(media.id),ontoggle:move |id|master.set(Some(id)),radio_group:Some(format!("master-{id}")),ids:ids.clone(),caption:format!("{}×{} · {}{}",media.width.unwrap_or_default(),media.height.unwrap_or_default(),media.duration.map(|v|format!("{} · ",duration_label(v))).unwrap_or_default(),bytes(media.size.unwrap_or_default()))}}}
            ActionDialog{open:!action().is_empty(),title:crate::i18n::t("Resolve duplicate group?"),path:"/api/duplicates/resolve",method:Method::Post,body:Some(json!({"group_id":id,"action":frozen_action(),"master_media_id":if frozen_action()=="MARK_NOT_DUPLICATE"{None}else{frozen_master()}})),valid:frozen_action()=="MARK_NOT_DUPLICATE" || frozen_master().is_some(),destructive:frozen_action()!="MARK_NOT_DUPLICATE",onclose:move |_|action.set(String::new()),ondone:move |value:serde_json::Value|{if let Some(message)=resolve_notice(&value){notice.set(message);}
    if frozen_action()!="MARK_NOT_DUPLICATE"{invalidate.call(());}onresolved.call(value);},
                if frozen_action()=="MARK_NOT_DUPLICATE"{p{{crate::i18n::t("Keep every file and remember that this group is not duplicates?")}}}else{p{{crate::i18n::tr("Keep master media {0}.", &[("0", format!("{:}", frozen_master().unwrap_or_default()))])}}p{match frozen_action().as_str(){"DELETE_FILES"=>crate::i18n::text("Permanently delete the other writable files and their records. Read-only files are skipped."),"DELETE_RECORDS"=>crate::i18n::text("Remove the other records. Files stay on disk and may be imported again."),_=>crate::i18n::text("Remove the other records and blacklist their paths. Files stay on disk.")}}p{{crate::i18n::t("This cannot be undone.")}}}
            }
        }}
}

/// Why a resolved group stays open: files that could not be deleted take
/// precedence over read-only files that were skipped.
fn resolve_notice(value: &serde_json::Value) -> Option<String> {
    let failed = value["failed_files"].as_i64().unwrap_or_default();
    let skipped = value["skipped_read_only"].as_i64().unwrap_or_default();
    if failed > 0 {
        Some(crate::i18n::tr(
            "{0} files could not be deleted. The group stays open for review.",
            &[("0", failed.to_string())],
        ))
    } else if skipped > 0 {
        Some(crate::i18n::tr(
            "{0} read-only files were skipped.",
            &[("0", skipped.to_string())],
        ))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::resolve_notice;
    use serde_json::json;

    #[test]
    fn failed_deletions_explain_why_the_group_stays() {
        assert_eq!(
            resolve_notice(&json!({"failed_files": 1, "skipped_read_only": 2})).as_deref(),
            Some("1 files could not be deleted. The group stays open for review.")
        );
        assert_eq!(
            resolve_notice(&json!({"failed_files": 0, "skipped_read_only": 2})).as_deref(),
            Some("2 read-only files were skipped.")
        );
        assert_eq!(resolve_notice(&json!({"message": "ok"})), None);
    }
}
