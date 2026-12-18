use super::{CollectionCard, ReadStatus};
use crate::{
    actions::ActionDialog,
    api::{Method, Query},
    config::RuntimeConfig,
    data::{PagedMedia, use_paged, use_read},
    library::{MediaCard, use_library_store},
    routes::{Route, RouteQuery},
    search::{PersonResultCard, TagResultCard, TagSort, use_tag_sort},
    ui::{Button, ButtonVariant, Choice, InfiniteList, Select},
};
use dioxus::prelude::*;
use omoide_types::{HighlightYear, MediaPreview, PersonRead, PlaceCountry, TagRead, TagSearchHit};

#[component]
pub fn PlacesPage() -> Element {
    let config = use_context::<RuntimeConfig>();
    let events = crate::tasks::use_task_events(true);
    let version = events.snapshot.read().version(&["geocode_places"]);
    let mut data = use_read::<Vec<PlaceCountry>>("/api/places".into(), Query::default(), version);
    let mut launch = use_signal(|| false);
    let mut notice = use_signal(String::new);
    rsx! {document::Title{{crate::i18n::t("Places · Omoide")}}section{class:"page",h1{{crate::i18n::t("Places")}}
        div{class:"library-toolbar",
            Link{class:"ui-button secondary",to:Route::Map{params:Default::default()},{crate::i18n::t("Show on map")}}
            if !config.presentation_mode{Link{class:"ui-button secondary",to:Route::MapEditor{params:Default::default()},{crate::i18n::t("Add locations")}}}
            if !config.presentation_mode{Button{variant:ButtonVariant::Quiet,onclick:move |_|launch.set(true),{crate::i18n::t("Look up place names")}}}
        }
        if !notice().is_empty(){p{role:"status","{notice}"}}
        ReadStatus{loading:data.pending(),error:data().and_then(Result::err).map(|e|e.message),onretry:move |_|data.restart()}
        if let Some(Ok(countries))=data(){if countries.is_empty(){p{{crate::i18n::t("No places yet. Geocode new media to turn GPS data into browsable cities and countries, offline.")}}}
            for country in countries{section{key:"{country.country}",h2{{crate::i18n::tr("{0} · {1} items", &[("0", country.country.to_string()), ("1", format!("{:}", country.count))])}}div{class:"collection-grid",for city in country.cities{CollectionCard{key:"{city.city}",title:if city.city.is_empty(){crate::i18n::t("Unknown city")}else{city.city.clone()},caption:crate::i18n::tr("{0} items", &[("0", format!("{:}", city.count))]),cover:city.cover_thumbnail,to:Route::PlaceMedia{params:RouteQuery(vec![("city".into(),city.city),("country".into(),country.country.clone())])}}}}}}
        }
        ActionDialog{open:launch(),title:crate::i18n::t("Look up place names"),path:"/api/tasks/geocode_places",method:Method::Post,onclose:move |_|launch.set(false),ondone:move |_|{notice.set(crate::i18n::text("Geocoding started. This page refreshes when done.").into());events.refresh();},p{{crate::i18n::t("Turn GPS data into city and country names using the offline location database?")}}}
    }}
}
#[component]
pub fn PlacePage(params: RouteQuery) -> Element {
    let city = params.get("city").unwrap_or_default();
    let country = params.get("country");
    let query = Query::default()
        .push_empty("city", city)
        .optional("country", country.filter(|v| !v.is_empty()));
    rsx! {document::Title{{crate::i18n::t("Place · Omoide")}}section{class:"page",h1{if city.is_empty(){{crate::i18n::t("Unknown city")}}else{"{city}"}if let Some(country)=country{", {country}"}}PagedMedia{path:"/api/places/media",query}}}
}
#[component]
pub fn TagsPage() -> Element {
    let library = use_library_store();
    let sort = use_tag_sort();
    let pager = use_paged::<TagSearchHit>(
        "/api/tags/".into(),
        Query::default().push("sort", sort()).push("previews", true),
        (library.tag_version)(),
    );
    let state = (pager.state)();
    rsx! {document::Title{{crate::i18n::t("Tags · Omoide")}}section{class:"page",h1{{crate::i18n::t("Tags")}}
        TagSort{sort}
        if state.items.is_empty() && state.initialized{p{{crate::i18n::t("No tags yet.")}}}
        InfiniteList{item_count:state.items.len(),has_more:pager.has_more(),loading:state.loading,error:state.error,cursor_key:pager.cursor_key(),onloadmore:move |_|pager.more(),div{class:"search-tags-grid",for hit in state.items{TagResultCard{key:"{hit.tag.id}",hit,ondelete:move |_|pager.reload()}}}}
    }}
}
#[component]
pub fn TagPage(id: String) -> Element {
    match id.parse::<i64>() {
        Ok(id) => rsx! {for key in [id]{TagDetail{key:"{key}",id}}},
        Err(_) => {
            rsx! {section{class:"page",h1{{crate::i18n::t("Tag")}}p{role:"alert",{crate::i18n::t("Invalid tag ID.")}}}}
        }
    }
}
#[component]
fn TagDetail(id: i64) -> Element {
    let config = use_context::<RuntimeConfig>();
    let library = use_library_store();
    let version = (library.tag_version)();
    let mut data = use_read::<TagRead>(format!("/api/tags/{id}"), Query::default(), version);
    rsx! {document::Title{{crate::i18n::t("Tag · Omoide")}}section{class:"page",
        ReadStatus{loading:data.pending(),error:data().and_then(Result::err).map(|e|e.message),onretry:move |_|data.restart()}
        if let Some(Ok(tag))=data(){h1{{crate::i18n::tr("Tag: #{0}", &[("0", tag.name.to_string())])}}h2{{crate::i18n::t("Media")}}PagedMedia{path:"/api/media/",query:Query::default().push("sort","newest").push("tags",&tag.name),revision:version,filterable:true}
            if config.enable_people{section{aria_label:crate::i18n::t("People with this tag"),h2{{crate::i18n::t("People")}}div{class:"search-people-grid size-medium",for person in tag.persons{PersonResultCard{key:"{person.id}",person:PersonRead{id:person.id,name:person.name,profile_face:person.profile_face,appearance_count:None,is_favorite:false}}}}}}
        }
    }}
}
#[component]
pub fn HighlightsPage() -> Element {
    let mut years = use_read::<Vec<HighlightYear>>(
        "/api/memories/highlights/years".into(),
        Query::default(),
        0,
    );
    let mut year = crate::history::use_view_signal("year", || None::<i64>);
    use_effect(move || {
        if let Some(Ok(items)) = years()
            && !items.iter().any(|item| Some(item.year) == *year.peek())
            && let Some(first) = items.first()
        {
            year.set(Some(first.year));
        }
    });
    rsx! {document::Title{{crate::i18n::t("Highlights · Omoide")}}section{class:"page",h1{{crate::i18n::t("Highlights")}}p{{crate::i18n::t("The best of each year, picked from favorites, faces, sharpness and views.")}}
        ReadStatus{loading:years.pending(),error:years().and_then(Result::err).map(|e|e.message),onretry:move |_|years.restart()}
        if let Some(Ok(items))=years(){if items.is_empty(){p{{crate::i18n::t("No highlights. Scan and process some media first.")}}}else{Select{id:"highlight-year",label:crate::i18n::t("Year"),value:year().map(|v|v.to_string()).unwrap_or_default(),options:items.into_iter().map(|v|Choice::new(v.year.to_string(),v.year.to_string())).collect(),onchange:move |v:String|year.set(v.parse().ok())}}}
        if let Some(year)=year(){HighlightMedia{year}}
    }}
}
#[component]
fn HighlightMedia(year: i64) -> Element {
    let mut data = use_read::<Vec<MediaPreview>>(
        "/api/memories/highlights".into(),
        Query::default().push("year", year).push("limit", 60),
        0,
    );
    rsx! {ReadStatus{loading:data.pending(),error:data().and_then(Result::err).map(|e|e.message),onretry:move |_|data.restart()}
        if let Some(Ok(items))=data(){if items.is_empty(){p{{crate::i18n::t("No highlights for this year.")}}}div{class:"media-grid",for media in &items{MediaCard{key:"{media.id}",media:media.clone(),list_key:format!("highlights-{year}"),navigation_ids:items.iter().map(|m|m.id).collect::<Vec<_>>()}}}}
    }
}
