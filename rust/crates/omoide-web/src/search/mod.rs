//! Search resources, cached result contexts and reusable result cards.
mod cards;
pub use cards::{PersonResultCard, SceneResultCard, TagResultCard};
mod header;
mod model;
mod results;
use crate::api::search::{SearchCategory, SearchItem};
use dioxus::prelude::*;
pub use header::HeaderSearch;
pub use model::scene_timestamp as scene_time;
use model::{SearchSpec, SearchState};
use omoide_types::MediaPreview;
pub use results::SearchResultsPage;
use std::{cell::RefCell, collections::HashMap, rc::Rc};

const TAG_SORTS: [(&str, &str); 6] = [
    ("newest", "Newest first"),
    ("oldest", "Oldest first"),
    ("name_asc", "Name (A–Z)"),
    ("name_desc", "Name (Z–A)"),
    ("usage_desc", "Most used"),
    ("usage_asc", "Least used"),
];

pub(crate) fn use_tag_sort() -> Signal<String> {
    use_signal(|| {
        crate::library::preference("tagsSort")
            .filter(|v| TAG_SORTS.iter().any(|(key, _)| key == v))
            .unwrap_or_else(|| "newest".into())
    })
}

#[component]
pub(crate) fn TagSort(mut sort: Signal<String>) -> Element {
    rsx! {
        div { class: "library-toolbar",
            crate::ui::Select {
                id: "tags-sort", label: crate::i18n::t("Sort tags"), value: sort(),
                options: TAG_SORTS.iter().map(|(key, label)| crate::ui::Choice::new(*key, crate::i18n::t(label))).collect(),
                onchange: move |value: String| {
                    crate::library::save_preference("tagsSort", &value);
                    sort.set(value);
                }
            }
        }
    }
}

#[derive(Clone)]
pub struct SearchStore {
    cache: Rc<RefCell<HashMap<String, SearchState>>>,
    pub(crate) images: Signal<HashMap<String, Vec<MediaPreview>>>,
    pub(crate) image_sequence: Signal<u64>,
    pub(crate) fresh: Signal<(SearchCategory, String, u64)>,
    pub(crate) person_favorites: Signal<HashMap<i64, bool>>,
}
impl SearchStore {
    pub fn begin_text(&mut self, category: SearchCategory, query: String) {
        self.cache.borrow_mut().retain(|key, _| {
            serde_json::from_str::<SearchSpec>(key).map_or(true, |s| {
                s.category != category || s.query != query || s.image.is_some()
            })
        });
        let seq = self.fresh.peek().2 + 1;
        self.fresh.set((category, query, seq));
    }
    pub(crate) fn invalidate_people(&self) {
        self.cache.borrow_mut().retain(|key, _| {
            serde_json::from_str::<SearchSpec>(key).is_ok_and(|spec| {
                spec.image.is_some()
                    && !spec
                        .filters
                        .iter()
                        .any(|(k, _)| results::PEOPLE_FILTERS.contains(&k.as_str()))
            })
        });
    }
    pub fn invalidate_media(&mut self) {
        self.cache.borrow_mut().clear();
        self.images.write().clear();
    }
    pub fn remove_media(&mut self, id: i64) {
        for state in self.cache.borrow_mut().values_mut() {
            state.items.retain(|v| {
                !matches!(v,SearchItem::Media(m) if m.id==id)
                    && !matches!(v,SearchItem::Scene(s) if s.media_id==id)
            });
        }
        for items in self.images.write().values_mut() {
            items.retain(|v| v.id != id);
        }
    }
    fn remove_tag(&self, id: i64) {
        for state in self.cache.borrow_mut().values_mut() {
            state
                .items
                .retain(|v| !matches!(v,SearchItem::Tag(t) if t.tag.id==id));
        }
    }
}
pub fn use_search_store() -> SearchStore {
    use_context::<SearchStore>()
}
#[component]
pub fn SearchProvider(children: Element) -> Element {
    let mut store = use_context_provider(|| SearchStore {
        cache: Rc::new(RefCell::new(HashMap::new())),
        images: Signal::new(HashMap::new()),
        image_sequence: Signal::new(0),
        fresh: Signal::new((SearchCategory::Media, String::new(), 0)),
        person_favorites: Signal::new(HashMap::new()),
    });
    let tasks = crate::tasks::use_task_events(false);
    let revision = tasks.snapshot.read().version(&["rebuild_clip_index"]);
    let mut seen = use_signal(|| revision);
    use_effect(use_reactive((&revision,), move |(revision,)| {
        if *seen.peek() != revision {
            seen.set(revision);
            store.invalidate_media();
        }
    }));
    rsx! {{children}}
}
