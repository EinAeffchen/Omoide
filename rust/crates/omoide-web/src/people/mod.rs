//! People, face curation, timeline and relationships.
mod detail;
mod faces;
mod graph;
mod tags;
mod timeline;
use crate::{
    actions::ActionDialog,
    api::Method,
    api::Query,
    config::RuntimeConfig,
    data::use_paged,
    library::{preference, save_preference},
    search::{PersonResultCard, use_search_store},
    tasks::use_task_events,
    ui::{Button, ButtonVariant, Choice, InfiniteList, Select, TextField},
};
pub use detail::PersonDetailPage;
use dioxus::prelude::*;
pub use faces::FaceManager;
pub use faces::FaceReviewStore;
use omoide_types::PersonRead;
use serde_json::json;
pub use tags::{FilterPicker, TagsEditor};

pub const SORTS: [(&str, &str); 8] = [
    ("appearances_desc", "Most media"),
    ("appearances_asc", "Fewest media"),
    ("name_asc", "Name (A–Z)"),
    ("name_desc", "Name (Z–A)"),
    ("views_desc", "Most viewed"),
    ("favorites", "Favorites first"),
    ("newest", "Newest"),
    ("oldest", "Oldest"),
];
#[component]
pub fn PeoplePage() -> Element {
    let config = use_context::<RuntimeConfig>();
    if !config.enable_people {
        return rsx! {section{class:"page",h1{{crate::i18n::t("People disabled!")}}}};
    }
    rsx! {PeopleList{}}
}
#[component]
fn PeopleList() -> Element {
    let config = use_context::<RuntimeConfig>();
    let mut store = use_search_store();
    let events = use_task_events(true);
    let mut name = crate::history::use_view_signal("name", String::new);
    let mut sort = use_signal(|| {
        preference("peopleSort")
            .filter(|v| SORTS.iter().any(|(key, _)| key == v))
            .unwrap_or_else(|| "appearances_desc".into())
    });
    let debounced = use_resource(move || {
        let name = name();
        async move {
            #[cfg(target_arch = "wasm32")]
            gloo_timers::future::TimeoutFuture::new(300).await;
            name.trim().to_owned()
        }
    });
    let query = Query::default()
        .push(
            "name",
            debounced().unwrap_or_else(|| name.peek().trim().to_owned()),
        )
        .push("sort", sort());
    let version = events
        .snapshot
        .read()
        .version(&["process_media", "cluster_persons"]);
    let pager = use_paged::<PersonRead>("/api/person/".into(), query, version);
    let data = (pager.state)();
    let mut selecting = use_signal(|| false);
    let mut selected = use_signal(Vec::<i64>::new);
    let mut confirm = use_signal(|| false);
    let mut frozen = use_signal(Vec::<i64>::new);
    let mut notice = use_signal(|| None::<String>);
    use_effect(move || {
        let data = (pager.state)();
        if data.initialized && !data.loading {
            selected
                .write()
                .retain(|id| data.items.iter().any(|p| p.id == *id));
        }
    });
    rsx! {document::Title{{crate::i18n::t("People · Omoide")}}section{class:"page people-page",h1{{crate::i18n::t("People")}}
        div{class:"library-toolbar",TextField{id:"people-name",label:crate::i18n::t("Filter by name"),value:name(),oninput:move |v|name.set(v)}Button{variant:ButtonVariant::Quiet,onclick:move |_|name.set(String::new()),{crate::i18n::t("Clear filter")}}
            Select{id:"people-sort",label:crate::i18n::t("Sort people"),value:sort(),options:SORTS.iter().map(|(v,l)|Choice::new(*v,crate::i18n::t(l))).collect(),onchange:move |v:String|{save_preference("peopleSort",&v);sort.set(v);}}
            crate::library::DensityToggle{}
            if !config.presentation_mode && !selecting(){Button{variant:ButtonVariant::Secondary,onclick:move |_|{selecting.set(true);selected.set(vec![]);},{crate::i18n::t("Select")}}}
        }
        // Contextual action bar while selecting (U4).
        if selecting(){div{class:"selection-bar",role:"toolbar",aria_label:crate::i18n::t("Selected people"),
            strong{{crate::i18n::tr("{0} selected", &[("0", format!("{:}", selected.read().len()))])}}
            Button{variant:ButtonVariant::Danger,disabled:selected.read().is_empty(),onclick:move |_|{frozen.set(selected());confirm.set(true);},{crate::i18n::t("Delete")}}
            Button{variant:ButtonVariant::Quiet,onclick:move |_|{selecting.set(false);selected.set(vec![]);},{crate::i18n::t("Cancel")}}
        }}
        if let Some(text)=notice(){p{role:"status","{text}"}}
        if data.initialized && data.items.is_empty() && data.error.is_none(){p{{crate::i18n::t("No people found.")}}}
        InfiniteList{item_count:data.items.len(),has_more:pager.has_more(),loading:data.loading,error:data.error,cursor_key:pager.cursor_key(),onloadmore:move |_|pager.more(),div{class:"search-people-grid",aria_label:crate::i18n::t("People gallery"),for person in data.items{div{key:"{person.id}",PersonResultCard{person:person.clone(),selectable:selecting(),selected:selected.read().contains(&person.id),ontoggle:move |id|toggle(&mut selected,id)}}}}}
        ActionDialog{open:confirm(),title:crate::i18n::t("Delete Selected People"),path:"/api/person/bulk-delete",method:Method::Post,body:Some(json!({"person_ids":frozen()})),destructive:true,confirm_label:crate::i18n::t("Delete"),onclose:move |_|confirm.set(false),ondone:move |value:serde_json::Value|{
            let deleted=value["deleted_ids"].as_array().map(|v|v.iter().filter_map(|v|v.as_i64()).collect::<Vec<_>>()).unwrap_or_default();selected.write().retain(|id|!deleted.contains(id));for id in &deleted{store.person_favorites.write().remove(id);}notice.set(Some(crate::i18n::tr("Deleted {0} people; {1} skipped.", &[("0", format!("{:}", deleted.len())), ("1", format!("{:}", value["skipped_ids"].as_array().map_or(0,Vec::len)))])));if selected.read().is_empty(){selecting.set(false);}pager.reload();
        },p{{crate::i18n::tr("Delete {0} selected people? This cannot be undone. Media files are kept.", &[("0", format!("{:}", frozen.read().len()))])}}}
    }}
}
pub(crate) fn toggle(ids: &mut Signal<Vec<i64>>, id: i64) {
    let mut values = ids.write();
    if let Some(i) = values.iter().position(|v| *v == id) {
        values.remove(i);
    } else {
        values.push(id);
    }
}
#[component]
pub fn OrphanFacesPage() -> Element {
    let config = use_context::<RuntimeConfig>();
    if !config.enable_people {
        return rsx! {section{class:"page",h1{{crate::i18n::t("People disabled!")}}}};
    }
    rsx! {document::Title{{crate::i18n::t("Unassigned Faces · Omoide")}}section{class:"page",h1{{crate::i18n::t("Unassigned Faces")}}FaceManager{}}}
}
