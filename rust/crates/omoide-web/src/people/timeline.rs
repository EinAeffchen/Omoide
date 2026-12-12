use crate::{
    actions::ActionDialog,
    api::{Method, Query},
    config::RuntimeConfig,
    data::use_paged,
    library::MediaCard,
    ui::{Button, ButtonVariant, Dialog, TextField},
};
use dioxus::prelude::*;
use omoide_types::{MediaPreview, TimelineEventBase, TimelineItem};
use serde_json::json;
#[derive(Clone)]
struct Group {
    date: String,
    media: Vec<MediaPreview>,
    event: Option<TimelineEventBase>,
}
fn groups(items: Vec<TimelineItem>) -> Vec<Group> {
    let mut groups: Vec<Group> = vec![];
    for item in items {
        match item {
            TimelineItem::TimelineEventItem(v) => groups.push(Group {
                date: v.date.to_string(),
                media: vec![],
                event: Some(v.event),
            }),
            TimelineItem::TimelineMediaItem(v) => {
                let date = v.date.to_string();
                if let Some(last) = groups.last_mut()
                    && last.event.is_none()
                    && last.date == date
                {
                    last.media.push(v.items);
                } else {
                    groups.push(Group {
                        date,
                        media: vec![v.items],
                        event: None,
                    });
                }
            }
        }
    }
    groups
}
#[component]
pub fn PersonTimeline(
    id: i64,
    revision: u64,
    onchanged: EventHandler<()>,
    onjump: EventHandler<i64>,
) -> Element {
    let config = use_context::<RuntimeConfig>();
    let pager = use_paged::<TimelineItem>(
        format!("/api/person/{id}/timeline"),
        Query::default().push("limit", 100),
        revision,
    );
    let state = (pager.state)();
    let display = groups(state.items.clone());
    let mut action = use_signal(String::new);
    let mut event = use_signal(|| None::<i64>);
    let mut title = use_signal(String::new);
    let mut date = use_signal(String::new);
    let mut description = use_signal(String::new);
    let mut yearly = use_signal(|| false);
    let mut day = use_signal(|| None::<String>);
    let mut media_remove = use_signal(|| None::<i64>);
    let (method, path, body) = if action() == "delete" {
        (
            Method::Delete,
            format!("/api/person/{id}/events/{}", event().unwrap_or_default()),
            None,
        )
    } else {
        (
            if event().is_some() {
                Method::Put
            } else {
                Method::Post
            },
            event().map_or_else(
                || format!("/api/person/{id}/events"),
                |event| format!("/api/person/{id}/events/{event}"),
            ),
            Some(
                json!({"title":title().trim(),"event_date":date(),"description":description(),"recurrence":if yearly(){Some("yearly")}else{None}}),
            ),
        )
    };
    rsx! {section{aria_label:crate::i18n::t("Person timeline"),
        if !config.presentation_mode{Button{onclick:move |_|{event.set(None);title.set(String::new());description.set(String::new());date.set(String::new());yearly.set(false);action.set("edit".into());},{crate::i18n::t("Add Event")}}}
        if state.loading{p{role:"status",{crate::i18n::t("Loading timeline…")}}}
        if state.items.is_empty() && state.initialized{p{{crate::i18n::t("No timeline entries.")}}}
        for (index,group) in display.iter().enumerate(){section{class:"timeline-entry",key:"{index}",h3{"{group.date}"}
            if let Some(value)=group.event.clone(){h4{"{value.title}"}if let Some(text)=value.description.clone(){p{"{text}"}}if value.recurrence.is_some(){span{class:"ui-chip",{crate::i18n::t("Yearly")}}}
                if !config.presentation_mode && let Some(id)=value.id{Button{variant:ButtonVariant::Quiet,onclick:move |_|{event.set(Some(id));title.set(value.title.clone());description.set(value.description.clone().unwrap_or_default());date.set(value.event_date.to_string());yearly.set(value.recurrence.as_deref()==Some("yearly"));action.set("edit".into());},{crate::i18n::t("Edit event")}}Button{variant:ButtonVariant::Danger,onclick:move |_|{event.set(Some(id));action.set("delete".into());},{crate::i18n::t("Delete event")}}}
            }else{div{class:"media-grid",for media in group.media.iter().take(4){div{key:"{media.id}",MediaCard{media:media.clone(),navigation_ids:group.media.iter().map(|m|m.id).collect::<Vec<_>>()}Button{variant:ButtonVariant::Quiet,onclick:{let mid=media.id;move |_|onjump.call(mid)},{crate::i18n::t("Show faces")}}if !config.presentation_mode{Button{variant:ButtonVariant::Quiet,onclick:{let mid=media.id;move |_|media_remove.set(Some(mid))},{crate::i18n::t("Unmatch media")}}}}}Button{variant:ButtonVariant::Quiet,onclick:{let date=group.date.clone();move |_|day.set(Some(date.clone()))},{crate::i18n::tr("View all {0} media", &[("0", format!("{:}", group.media.len()))])}}}}
        }}
        crate::ui::InfiniteList{item_count:state.items.len(),has_more:pager.has_more(),loading:state.loading,error:state.error,cursor_key:pager.cursor_key(),onloadmore:move |_|pager.more(),div{}}
        Dialog{open:day().is_some(),title:day().unwrap_or_default(),class:"media-detail-dialog",onclose:move |_|day.set(None),div{class:"media-grid",for group in display.iter().filter(|g|Some(&g.date)==day.read().as_ref()){for media in &group.media{MediaCard{key:"{media.id}",media:media.clone(),navigation_ids:group.media.iter().map(|m|m.id).collect::<Vec<_>>()}}}}}
        ActionDialog{open:!action().is_empty(),title:if action()=="delete"{crate::i18n::t("Delete timeline event?")}else if event().is_some(){crate::i18n::t("Edit timeline event")}else{crate::i18n::t("Add timeline event")},method,path,body,valid:action()=="delete" || (!title.read().trim().is_empty() && date.read().len()==10),destructive:action()=="delete",onclose:move |_|action.set(String::new()),ondone:move |_|{pager.reload();onchanged.call(());},
            if action()=="delete"{p{{crate::i18n::t("Delete this timeline event? This cannot be undone.")}}}else{TextField{id:"event-title",label:crate::i18n::t("Event Title"),value:title(),oninput:move |v|title.set(v)}TextField{id:"event-date",label:crate::i18n::t("Event Date"),kind:"date",value:date(),oninput:move |v|date.set(v)}TextField{id:"event-description",label:crate::i18n::t("Description"),value:description(),oninput:move |v|description.set(v)}label{input{r#type:"checkbox",checked:yearly(),onchange:move |e|yearly.set(e.checked())}{crate::i18n::t("This event recurs yearly")}}}
        }
        ActionDialog{open:media_remove().is_some(),title:crate::i18n::t("Unmatch media?"),path:format!("/api/person/{id}/media/{}/detach",media_remove().unwrap_or_default()),method:Method::Post,onclose:move |_|media_remove.set(None),ondone:move |_|{pager.reload();onchanged.call(());},p{{crate::i18n::t("Remove this appearance from the person? The file is kept.")}}}
    }}
}
