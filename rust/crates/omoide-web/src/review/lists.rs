use super::{MaintenanceNav, ResolveToolbar, ReviewTile, bytes, toggle};
use crate::{
    actions::ActionDialog,
    api::{Method, Query, tasks::Processor},
    config::RuntimeConfig,
    data::use_paged,
    library::{CardMedia, preference, save_preference, use_library_store},
    ui::{Button, ButtonVariant, Choice, InfiniteList, Select},
};
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct ReviewItem {
    #[serde(flatten)]
    media: CardMedia,
    size: i64,
    laplacian_score: Option<f64>,
    pixel_count: Option<i64>,
}
fn number(key: &str, default: f64, min: f64, max: f64) -> f64 {
    preference(key)
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|v| v.is_finite())
        .unwrap_or(default)
        .clamp(min, max)
}
#[component]
pub fn ReviewPage(kind: String) -> Element {
    rsx! {for key in [kind.clone()]{ReviewList{key:"{key}",kind:kind.clone()}}}
}
#[component]
fn ReviewList(kind: String) -> Element {
    let config = use_context::<RuntimeConfig>();
    let events = crate::tasks::use_task_events(true);
    let library = use_library_store();
    let (title, description, key, default, min, max, step) = match kind.as_str() {
        "blur" => (
            crate::i18n::text("Blurry Images"),
            crate::i18n::text(
                "Laplacian variance below the threshold. Lower scores mean blurrier images.",
            ),
            "reviewBlurThreshold",
            100.,
            0.,
            500.,
            5.,
        ),
        "lowresolution" => (
            crate::i18n::text("Low Resolution"),
            crate::i18n::text(
                "Media whose width × height is below the threshold, lowest resolution first.",
            ),
            "reviewLowResMaxMp",
            1.,
            0.1,
            5.,
            0.1,
        ),
        "shortvideos" => (
            crate::i18n::text("Short Videos"),
            crate::i18n::text("Videos shorter than the threshold duration, shortest first."),
            "reviewShortVideoMaxSeconds",
            10.,
            1.,
            120.,
            1.,
        ),
        "nopersons" => (
            crate::i18n::text("No Persons Detected"),
            crate::i18n::text(
                "Review media with no person association; use All unlinked to include unprocessed media.",
            ),
            "",
            0.,
            0.,
            0.,
            1.,
        ),
        "untagged" => (
            crate::i18n::text("Untagged Media"),
            crate::i18n::text("Media without tags. Open a thumbnail to categorize it."),
            "",
            0.,
            0.,
            0.,
            1.,
        ),
        _ => (
            crate::i18n::text("No EXIF Date"),
            crate::i18n::text("Media without a capture timestamp in EXIF metadata."),
            "",
            0.,
            0.,
            0.,
            1.,
        ),
    };
    let mut value = use_signal(|| number(key, default, min, max));
    let mut draft = use_signal(move || *value.peek());
    let mut media_type = crate::history::use_view_signal("media_type", String::new);
    let mut scope = crate::history::use_view_signal("scope", || "processed".to_owned());
    let mut selected = use_signal(Vec::<i64>::new);
    let mut query = Query::default()
        .push("limit", 50)
        .push("media_type", media_type());
    let mut filters = json!({});
    if !media_type().is_empty() {
        filters["media_type"] = json!(media_type());
    }
    match kind.as_str() {
        "blur" => {
            query = query.push("threshold", value());
            filters["threshold"] = json!(value());
        }
        "lowresolution" => {
            let pixels = (value() * 1e6).round() as i64;
            query = query.push("max_pixels", pixels);
            filters["max_pixels"] = json!(pixels);
        }
        "shortvideos" => {
            query = query.push("max_duration", value());
            filters["max_duration"] = json!(value());
        }
        "nopersons" => {
            query = query.push("scope", scope());
            filters["scope"] = json!(scope());
        }
        _ => {}
    }
    let version = events.snapshot.read().version(&[
        "process_media",
        "cluster_persons",
        "run_processor_for_media",
        "compute_blur_scores",
    ]) + if kind == "untagged" {
        (library.tag_version)()
    } else {
        0
    };
    let path = format!("/api/{kind}");
    let pager = use_paged::<ReviewItem>(path.clone(), query, version);
    let state = (pager.state)();
    let total = state.total.unwrap_or(state.items.len() as i64);
    let ids = state.items.iter().map(|v| v.media.id).collect::<Vec<_>>();
    let shown_size = state.items.iter().map(|v| v.size).sum();
    let filter_key = filters.to_string();
    use_effect(use_reactive((&filter_key, &version), move |_| {
        selected.set(vec![])
    }));
    let mut notice = use_signal(String::new);
    let mut run = use_signal(|| false);
    let mut scoring = use_signal(|| false);
    let mut rerun_ids = use_signal(Vec::<i64>::new);
    let mut processors = use_signal(Vec::<String>::new);
    let can_rerun = ["blur", "nopersons"].contains(&kind.as_str());
    let scoring_active = events
        .snapshot
        .read()
        .active
        .iter()
        .any(|t| t.task_type == "compute_blur_scores");
    let threshold_label = if kind == "blur" {
        crate::i18n::text("Blur threshold")
    } else if kind == "lowresolution" {
        crate::i18n::text("Max resolution (MP)")
    } else {
        crate::i18n::text("Max duration (seconds)")
    };
    rsx! {document::Title{{crate::i18n::tr("{0} · Omoide", &[("0", title.to_string())])}}MaintenanceNav{}section{class:"page review-page",h1{"{title}"}p{"{description}"}
        div{class:"library-toolbar",
            if !key.is_empty(){label{class:"review-slider",r#for:"review-threshold","{threshold_label}: {draft}" input{id:"review-threshold",r#type:"range",min,max,step,value:draft(),oninput:move |e|{if let Ok(v)=e.value().parse::<f64>(){draft.set(v);}},onchange:move |e|{if let Ok(v)=e.value().parse::<f64>(){let v=v.clamp(min,max);value.set(v);draft.set(v);save_preference(key,&v.to_string());}}}}}
            if kind!="shortvideos"{Select{id:"review-type",label:crate::i18n::t("Media type"),value:media_type(),options:vec![Choice::new("",crate::i18n::t("All")),Choice::new("image",crate::i18n::t("Images")),Choice::new("video",crate::i18n::t("Videos"))],onchange:move |v|media_type.set(v)}}
            if kind=="nopersons"{Select{id:"review-scope",label:crate::i18n::t("Scope"),value:scope(),options:vec![Choice::new("processed",crate::i18n::t("Processed — no persons found")),Choice::new("all",crate::i18n::t("All unlinked to any person"))],onchange:move |v|scope.set(v)}}
            Button{variant:ButtonVariant::Quiet,disabled:state.loading,onclick:move |_|pager.reload(),{crate::i18n::t("Refresh review")}}
            if !config.presentation_mode && kind=="blur"{Button{variant:ButtonVariant::Secondary,disabled:scoring_active,onclick:move |_|scoring.set(true),{crate::i18n::t("Score unscored media")}}}
            if !config.presentation_mode && can_rerun{Button{variant:ButtonVariant::Secondary,disabled:ids.is_empty(),onclick:{let ids=ids.clone();move |_|{rerun_ids.set(if selected.peek().is_empty(){ids.clone()}else{selected()});processors.set(vec![]);run.set(true);}},{crate::i18n::t("Rerun Processors")}}}
        }
        for task in events.snapshot.read().active.iter().filter(|t|["compute_blur_scores","process_media","cluster_persons"].contains(&t.task_type.as_str())){p{role:"status","{task.task_type}: {task.processed}/{task.total}"}}
        if !notice().is_empty(){p{role:"status","{notice}"}}
        ResolveToolbar{path:format!("{path}/resolve"),filters,selected,total,visible:ids.clone(),shown_size,onresolved:move |value:serde_json::Value|{notice.set(crate::i18n::tr("{0} items processed.", &[("0", format!("{:}", value["removed"].as_i64().unwrap_or_default()))]));pager.reload();}}
        if state.initialized && state.items.is_empty(){p{{crate::i18n::t("No matching media.")}}}
        InfiniteList{item_count:state.items.len(),has_more:pager.has_more(),loading:state.loading,error:state.error,cursor_key:pager.cursor_key(),onloadmore:move |_|pager.more(),div{class:"review-grid",for row in state.items{ReviewTile{key:"{row.media.id}",media:row.media.clone(),selected:selected.read().contains(&row.media.id),ontoggle:move |id|toggle(selected,id),ids:ids.clone(),caption:format!("{}{}{}",bytes(row.size),row.laplacian_score.map(|v|crate::i18n::tr(" · Blur {0}", &[("0", format!("{:.1}", v))])).unwrap_or_default(),row.pixel_count.map(|v|format!(" · {:.2} MP",v as f64/1e6)).or_else(||row.media.duration.map(|v|format!(" · {v:.1}s"))).unwrap_or_default())}}}}
        ActionDialog{open:scoring(),valid:!scoring_active,title:crate::i18n::t("Score unscored media"),path:"/api/tasks/compute_blur_scores",method:Method::Post,onclose:move |_|scoring.set(false),ondone:move |_|{notice.set(crate::i18n::text("Blur scoring started.").into());events.refresh();},p{{crate::i18n::t("Compute blur scores for unscored media?")}}}
        ActionDialog{open:run(),title:crate::i18n::t("Rerun Processors"),path:"/api/tasks/run_processors_for_media",method:Method::Post,body:Some(json!({"media_ids":rerun_ids(),"processor_names":processors()})),valid:!processors.read().is_empty(),onclose:move |_|run.set(false),ondone:move |_|{notice.set(crate::i18n::text("Processing started.").into());events.refresh();},p{{crate::i18n::tr("{0} media selected.", &[("0", format!("{:}", rerun_ids.read().len()))])}}for processor in Processor::ALL{label{input{r#type:"checkbox",checked:processors.read().iter().any(|v|v==processor.key()),onchange:move |_|{let mut values=processors.write();if let Some(i)=values.iter().position(|v|v==processor.key()){values.remove(i);}else{values.push(processor.key().into());}}}"{processor.label()}"}}}
    }}
}
