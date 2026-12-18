use super::{
    TagSort,
    cards::{PersonResultCard, SceneResultCard, TagResultCard},
    model::SearchSpec,
    use_search_store, use_tag_sort,
};
use crate::{
    api::{
        ApiClient, RequestAbort,
        search::{SearchCategory, SearchItem},
    },
    config::RuntimeConfig,
    library::{FILTER_KEYS, MediaFilters},
    library::{MediaCard, preference, save_preference, scroll_to, scroll_y, use_library_store},
    people::FilterPicker,
    routes::{Route, RouteQuery},
    tasks::use_task_events,
    ui::{Button, ButtonVariant, Choice, InfiniteList, Select, Skeleton},
};
use dioxus::prelude::*;

pub(super) const PEOPLE_FILTERS: [&str; 2] = ["include_person_ids", "exclude_person_ids"];

#[component]
pub fn SearchResultsPage(params: RouteQuery) -> Element {
    let config = use_context::<RuntimeConfig>();
    let category = SearchCategory::parse(params.get("category"));
    let tag_sort = use_tag_sort();
    let mut order = use_signal(|| {
        preference("searchOrderBy")
            .filter(|v| v == "date" || v == "relevance")
            .unwrap_or_else(|| "relevance".into())
    });
    let query = params.get("query").unwrap_or("").to_owned();
    let image = if category == SearchCategory::Media {
        params.get("image").map(str::to_owned)
    } else {
        None
    };
    let nav = use_navigator();
    let filterable = matches!(category, SearchCategory::Media | SearchCategory::Scene);
    let filters = params
        .0
        .iter()
        .filter(|(k, v)| {
            filterable
                && !v.is_empty()
                && (FILTER_KEYS.contains(&k.as_str())
                    || (config.enable_people && PEOPLE_FILTERS.contains(&k.as_str())))
        })
        .cloned()
        .collect::<Vec<_>>();
    let count = filters.len();
    let mut expanded = use_signal(|| count > 0);
    let spec = SearchSpec {
        filters,
        category,
        query: query.clone(),
        order: if category == SearchCategory::Media && image.is_none() {
            order()
        } else if category == SearchCategory::Tag {
            tag_sort()
        } else {
            String::new()
        },
        image,
    };
    let title = if spec.image.is_some() {
        crate::i18n::text("Similar Image Results").into()
    } else {
        crate::i18n::tr("Search Results for \"{0}\"", &[("0", query.to_string())])
    };
    rsx! {document::Title{{crate::i18n::tr("{0} · Omoide", &[("0", title.to_string())])}}section{class:"page search-results",h1{"{title}"}
        if category==SearchCategory::Person && !config.enable_people{p{role:"status",{crate::i18n::t("People search is disabled.")}}}
        else if query.trim().is_empty() && spec.image.is_none(){p{{crate::i18n::t("Enter a search above to find media, people, tags or scenes.")}}}
        else{
            if filterable{
                div{class:"library-toolbar",
                    if category==SearchCategory::Media && spec.image.is_none(){
                        Select{id:"search-order",label:crate::i18n::t("Order results"),value:order(),
                            options:vec![Choice::new("relevance",crate::i18n::t("Relevance")),Choice::new("date",crate::i18n::t("Newest first"))],
                            onchange:move |v:String|{save_preference("searchOrderBy",&v);order.set(v);}}
                    }
                    if category==SearchCategory::Media{
                        Select{id:"search-media-filter",label:crate::i18n::t("Media type"),value:params.get("media_type").unwrap_or("all").to_owned(),
                            options:vec![Choice::new("all",crate::i18n::t("All")),Choice::new("image",crate::i18n::t("Images")),Choice::new("video",crate::i18n::t("Videos"))],
                            onchange:{let params=params.clone();move |v:String|{
                                let params=if v=="image"{params.updated(&[("min_duration",None),("max_duration",None)])}else{params.clone()};
                                nav.push(Route::Search{params:params.updated(&[("media_type",(v!="all").then_some(v))])});
                            }}}
                    }
                    button{r#type:"button",class:"ui-button secondary",aria_expanded:expanded().to_string(),aria_controls:"search-filters",onclick:move |_|expanded.toggle(),
                        {crate::i18n::tr("Filters ({0})", &[("0", count.to_string())])}
                        span{class:if expanded(){"filter-chevron expanded"}else{"filter-chevron"},crate::ui::Icon{kind:crate::ui::IconKind::ChevronRight}}
                    }
                    if category==SearchCategory::Media{
                        if !config.presentation_mode{crate::library::SelectionControls{}}
                        crate::library::DensityToggle{}
                    }
                }
                div{id:"search-filters",hidden:!expanded(),
                    for key in [params.updated(&[("media_type", None)])] {
                        SearchFilters{key:"{key}",params:params.clone(),active:expanded()}
                    }
                }
            }
            if category==SearchCategory::Person{div{class:"library-toolbar",crate::library::DensityToggle{}}}
            if category==SearchCategory::Tag{TagSort{sort:tag_sort}}
            for key in [spec.key()]{SearchListing{key:"{key}",spec:spec.clone()}}
        }
    }}
}
// URLs carry stable person IDs. Resolve the labels again on return so
// renames are reflected and a missing person can still be removed.
fn use_people_filter(params: &RouteQuery, key: &str, enabled: bool) -> Signal<Vec<Choice>> {
    let api = use_context::<ApiClient>();
    let mut selected = use_signal(|| {
        params
            .0
            .iter()
            .filter(|(k, _)| enabled && k == key)
            .filter_map(|(_, v)| v.parse::<i64>().ok())
            .map(|id| {
                Choice::new(
                    id.to_string(),
                    crate::i18n::tr("Person {0}", &[("0", id.to_string())]),
                )
            })
            .collect::<Vec<_>>()
    });
    use_resource(move || {
        let initial = selected.peek().clone();
        async move {
            let abort = RequestAbort::new();
            for choice in initial {
                let path = format!("/api/person/{}", choice.value);
                if let Ok(person) = api
                    .get::<omoide_types::PersonDetail>(&path, Default::default(), abort.signal())
                    .await
                    && let Some(name) = person.name.filter(|v| !v.trim().is_empty())
                    && let Some(item) = selected
                        .write()
                        .iter_mut()
                        .find(|p| p.value == choice.value)
                {
                    item.label = name;
                }
            }
        }
    });
    selected
}

#[component]
fn SearchFilters(params: RouteQuery, active: bool) -> Element {
    let nav = use_navigator();
    let enabled = use_context::<RuntimeConfig>().enable_people;
    let mut included = use_people_filter(&params, PEOPLE_FILTERS[0], enabled);
    let mut excluded = use_people_filter(&params, PEOPLE_FILTERS[1], enabled);
    rsx! {
        if enabled {
            div{class:"person-media-filters",
                FilterPicker{label:crate::i18n::t("Include all of these people"),kind:"person",selected:included,opposite:excluded,active}
                FilterPicker{label:crate::i18n::t("Exclude any of these people"),kind:"person",selected:excluded,opposite:included,active}
            }
        }
        MediaFilters{params,video:true,favorites:false,
            onclear:move |_|{included.set(vec![]);excluded.set(vec![]);},
            onapply:move |mut params:RouteQuery|{
                params.0.retain(|(key,_)|!PEOPLE_FILTERS.contains(&key.as_str()));
                for (key, people) in PEOPLE_FILTERS.into_iter().zip([included,excluded]){
                    params.0.extend(people.read().iter().map(|p|(key.to_owned(),p.value.clone())));
                }
                nav.push(Route::Search{params});
            }
        }
    }
}

#[component]
fn SearchListing(spec: SearchSpec) -> Element {
    let api = use_context::<ApiClient>();
    let config = use_context::<RuntimeConfig>();
    let store = use_search_store();
    let library = use_library_store();
    let events = use_task_events(true);
    let version = (library.tag_version)()
        + events.snapshot.read().version(&[
            "scan",
            "process_media",
            "auto_tag_custom",
            "rebuild_clip_index",
            "run_processor",
            "run_processor_for_media",
        ]);
    let key = spec.key();
    let mut initial = store.cache.borrow().get(&key).cloned().unwrap_or_default();
    if spec.image.is_none()
        && initial.revision != version
        && matches!(
            spec.category,
            SearchCategory::Media | SearchCategory::Tag | SearchCategory::Scene
        )
    {
        initial.reset();
    }
    let mut state = use_signal(|| initial);
    let is_image = spec.image.is_some();
    let image_items = spec
        .image
        .as_ref()
        .and_then(|token| store.images.read().get(token).cloned());
    let missing_image = is_image && image_items.is_none();
    let request_spec = spec.clone();
    let fetch = use_callback(move |reset: bool| {
        if state.peek().loading && !reset {
            return;
        }
        if reset {
            state.write().reset();
        }
        if missing_image {
            return;
        }
        if !reset && state.peek().initialized && state.peek().cursor.is_none() {
            return;
        }
        let cursor = state.peek().cursor.clone();
        let generation = state.peek().generation;
        {
            let mut data = state.write();
            data.revision = version;
            data.loading = true;
            data.error = None;
        }
        let spec = request_spec.clone();
        let image_items = image_items.clone();
        spawn(async move {
            let abort = RequestAbort::new();
            let result = if let Some(items) = image_items {
                api.filter_image_matches(items, &spec.filters, abort.signal())
                    .await
            } else {
                api.search_page(
                    spec.category,
                    &spec.query,
                    &spec.order,
                    &spec.filters,
                    cursor.as_deref(),
                    abort.signal(),
                )
                .await
            };
            if state.peek().generation != generation {
                return;
            }
            match result {
                Ok(page) => state.write().apply(page),
                Err(e) => {
                    let mut data = state.write();
                    data.loading = false;
                    data.error = Some(e.message);
                }
            }
        });
    });
    use_effect(move || {
        if spec.category == SearchCategory::Tag {
            fetch.call(true);
        } else if !state.peek().initialized {
            fetch.call(false);
        } else {
            scroll_to(state.peek().scroll);
        }
    });
    let mut last_fresh = use_signal(|| store.fresh.peek().2);
    let query = spec.query.clone();
    let category = spec.category;
    use_effect(move || {
        let (fresh_category, fresh_query, seq) = (store.fresh)();
        if seq != *last_fresh.peek() {
            last_fresh.set(seq);
            if !is_image && fresh_category == category && fresh_query == query {
                fetch.call(true);
            }
        }
    });
    let mut last_version = use_signal(|| version);
    use_effect(use_reactive((&version,), move |(version,)| {
        if *last_version.peek() != version {
            last_version.set(version);
            if !is_image
                && matches!(
                    category,
                    SearchCategory::Media | SearchCategory::Tag | SearchCategory::Scene
                )
            {
                fetch.call(true);
            }
        }
    }));
    let cleanup = store.cache.clone();
    let cleanup_key = key.clone();
    use_drop(move || {
        let mut saved = state.peek().clone();
        saved.loading = false;
        saved.scroll = scroll_y();
        cleanup.borrow_mut().insert(cleanup_key, saved);
    });
    let data = state();
    let warm = data.loading
        && data.items.is_empty()
        && matches!(category, SearchCategory::Media | SearchCategory::Scene);
    let warmup = use_resource(use_reactive((&warm,), move |(warm,)| async move {
        #[cfg(target_arch = "wasm32")]
        if warm {
            gloo_timers::future::TimeoutFuture::new(700).await;
        }
        warm
    }));
    let visible = data.items.clone();
    let ids = std::rc::Rc::new(
        visible
            .iter()
            .filter_map(|v| match v {
                SearchItem::Media(m) => Some(m.id),
                SearchItem::Scene(s) => Some(s.media_id),
                _ => None,
            })
            .filter({
                let mut seen = std::collections::HashSet::new();
                move |id| seen.insert(*id)
            })
            .collect::<Vec<_>>(),
    );
    let remove = use_callback(move |id: i64| {
        state
            .write()
            .items
            .retain(|v| !matches!(v,SearchItem::Tag(t) if t.tag.id==id));
    });
    rsx! {if missing_image{p{role:"status",{crate::i18n::t("These image search results are no longer available. Choose the image again using Search by image.")}}}
        else{
            if !is_image{Button{variant:ButtonVariant::Quiet,disabled:data.loading,onclick:move |_|fetch.call(true),{crate::i18n::t("Refresh results")}}}
            if warmup()==Some(true) && warm{p{role:"status",{crate::i18n::t("Warming up AI models for search. The first search can take a minute.")}}}
            if !data.initialized && data.loading{div{class:"search-grid",aria_label:crate::i18n::t("Loading search results"),for i in 0..6{Skeleton{key:"{i}",height:"180px"}}}}
            if config.enable_people && !is_image && !data.persons.is_empty(){section{aria_label:crate::i18n::t("Matched people"),h2{{crate::i18n::t("People")}}div{class:"search-people-strip",for person in data.persons.clone(){PersonResultCard{key:"{person.id}",person}}}}}
            if visible.is_empty() && data.initialized && !data.loading && data.error.is_none(){p{role:"status",{crate::i18n::t("No results found.")}}}
            InfiniteList{item_count:data.items.len(),has_more:data.has_more(),loading:data.loading,error:data.error.clone(),cursor_key:Some(format!("{}:{}",data.generation,data.cursor.as_deref().unwrap_or("first"))),onloadmore:move |_|fetch.call(false),
                div{class:if category==SearchCategory::Person{"search-people-grid"}else{"search-grid"},role:"region",aria_label:crate::i18n::t("Search results"),
                    for item in visible{match item{
                        SearchItem::Media(media)=>rsx!{MediaCard{key:"media-{media.id}",media,list_key:key.clone(),navigation_ids:ids.clone()}},
                        SearchItem::Person(person)=>rsx!{PersonResultCard{key:"person-{person.id}",person}},
                        SearchItem::Tag(hit)=>rsx!{TagResultCard{key:"tag-{hit.tag.id}",hit,ondelete:move |id|remove.call(id)}},
                        SearchItem::Scene(scene)=>rsx!{SceneResultCard{key:"scene-{scene.scene_id}",scene,list_key:key.clone(),ids:ids.clone()}},
                    }}
                }
            }
        }
    }
}
