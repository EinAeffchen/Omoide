//! Cancel-safe shared cursor resources for product pages.
use crate::api::{ApiClient, Query, RequestAbort};
use dioxus::prelude::*;

use serde::{Serialize, de::DeserializeOwned};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
};

pub type PageCache<T> = Rc<RefCell<HashMap<String, PageState<T>>>>;

#[derive(Clone, PartialEq)]
pub struct PageState<T> {
    pub items: Vec<T>,
    pub cursor: Option<String>,
    pub total: Option<i64>,
    pub summary: Vec<omoide_types::MissingSummaryEntry>,
    pub loading: bool,
    pub initialized: bool,
    pub error: Option<String>,
    key: String,
    url: String,
}
impl<T> Default for PageState<T> {
    fn default() -> Self {
        Self {
            items: vec![],
            cursor: None,
            total: None,
            summary: vec![],
            loading: false,
            initialized: false,
            error: None,
            key: String::new(),
            url: String::new(),
        }
    }
}
pub struct Pager<T: 'static> {
    pub state: Signal<PageState<T>>,
    next: Signal<u64>,
    refresh: Signal<u64>,
}
impl<T: 'static> Copy for Pager<T> {}
impl<T: 'static> Clone for Pager<T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<T: 'static> Pager<T> {
    pub fn more(mut self) {
        if !self.state.peek().loading && self.has_more() {
            self.next += 1;
        }
    }
    pub fn reload(mut self) {
        self.refresh += 1;
    }
    pub fn has_more(self) -> bool {
        !self.state.peek().initialized || self.state.peek().cursor.is_some()
    }
    pub fn cursor_key(self) -> Option<String> {
        Some(format!(
            "{}:{}",
            self.state.peek().key,
            self.state.peek().cursor.as_deref().unwrap_or("first")
        ))
    }
}
#[derive(serde::Deserialize)]
struct PageResponse<T> {
    #[serde(alias = "groups")]
    items: Vec<T>,
    next_cursor: Option<String>,
    #[serde(default)]
    total: Option<i64>,
    #[serde(default)]
    summary: Vec<omoide_types::MissingSummaryEntry>,
}
pub fn use_paged<T: Clone + PartialEq + Serialize + DeserializeOwned + 'static>(
    path: String,
    query: Query,
    revision: u64,
) -> Pager<T> {
    let pager = use_paged_cached(path, query, revision, None);
    // Re-fetch up to the previous page before restoring scroll. Keeping
    // only the query and count avoids showing stale rows after an edit.
    let mut saved = crate::history::use_view_snapshot("page-scroll", move || {
        let page = pager.state.peek();
        (
            page.url.clone(),
            page.items.len(),
            crate::library::scroll_y(),
        )
    });
    use_effect(move || {
        let Some((url, len, y)) = saved() else {
            return;
        };
        let page = pager.state.read();
        if !page.initialized || page.loading || page.error.is_some() {
            return;
        }
        if page.url == url && y > 0.0 {
            if page.items.len() < len && page.cursor.is_some() {
                pager.more();
                return;
            }
            crate::library::scroll_to(y);
        }
        saved.set(None);
    });
    pager
}

pub fn use_paged_cached<T: Clone + PartialEq + Serialize + DeserializeOwned + 'static>(
    path: String,
    query: Query,
    revision: u64,
    cache: Option<PageCache<T>>,
) -> Pager<T> {
    let api = use_context::<ApiClient>();
    let initial_key = format!("{}:{revision}:0", query.append_to(&path));
    let initial = cache
        .as_ref()
        .and_then(|c| c.borrow().get(&initial_key).cloned())
        .unwrap_or_default();
    let restored = initial.initialized;
    let mut first = use_signal(|| true);
    let mut state = use_signal(|| initial);
    use_drop(move || {
        if let Some(cache) = cache {
            let mut saved = state.peek().clone();
            saved.loading = false;
            cache.borrow_mut().insert(saved.key.clone(), saved);
        }
    });
    let next = use_signal(|| 0_u64);
    let refresh = use_signal(|| 0_u64);
    use_resource(use_reactive(
        (&path, &query, &revision),
        move |(path, query, revision)| {
            let skip = *first.peek() && restored;
            first.set(false);
            let _ = next();
            let url = query.append_to(&path);
            let key = format!("{url}:{revision}:{}", refresh());
            if state.peek().key != key {
                state.set(PageState {
                    key,
                    url,
                    ..Default::default()
                });
            }
            let cursor = state.peek().cursor.clone();
            {
                let mut s = state.write();
                s.loading = true;
                s.error = None;
            }
            async move {
                if skip {
                    state.write().loading = false;
                    return;
                }
                if path.is_empty() {
                    let mut s = state.write();
                    s.loading = false;
                    s.initialized = true;
                    return;
                }
                let abort = RequestAbort::new();
                let result = api
                    .get::<PageResponse<T>>(
                        &path,
                        query.optional("cursor", cursor.clone()),
                        abort.signal(),
                    )
                    .await;
                let mut s = state.write();
                s.loading = false;
                match result {
                    Ok(page) => {
                        let mut seen = s.items.iter().map(row_key).collect::<HashSet<_>>();
                        s.items
                            .extend(page.items.into_iter().filter(|v| seen.insert(row_key(v))));
                        let stalled = page.next_cursor.is_some() && page.next_cursor == cursor;
                        s.cursor = page.next_cursor;
                        s.total = page.total;
                        if cursor.is_none() {
                            s.summary = page.summary;
                        }
                        s.initialized = true;
                        s.error = stalled.then(|| {
                            crate::i18n::text("The server repeated a cursor. Refresh to continue.")
                                .into()
                        });
                    }
                    Err(e) => s.error = Some(e.message),
                }
            }
        },
    ));
    Pager {
        state,
        next,
        refresh,
    }
}
/// Scope-owned, abortable reads for lists without cursors and detail metadata.
pub fn use_read<T: Clone + DeserializeOwned + 'static>(
    path: String,
    query: Query,
    revision: u64,
) -> Resource<Result<T, crate::api::ApiError>> {
    let api = use_context::<ApiClient>();
    use_resource(use_reactive(
        (&path, &query, &revision),
        move |(path, query, revision)| async move {
            let _ = revision;
            let abort = RequestAbort::new();
            api.get(&path, query, abort.signal()).await
        },
    ))
}
fn row_key<T: Serialize>(item: &T) -> String {
    let v = serde_json::to_value(item).unwrap_or_default();
    v.get("id")
        .filter(|v| !v.is_null())
        .or_else(|| v.get("scene_id"))
        .or_else(|| v.get("group_id"))
        .map(|v| v.to_string())
        .unwrap_or_else(|| v.to_string())
}

#[component]
pub fn PagedMedia(
    path: String,
    #[props(default)] query: Query,
    #[props(default)] revision: u64,
    #[props(default)] person_id: Option<i64>,
    #[props(default)] ondetach: EventHandler<()>,
    #[props(default)] filterable: bool,
    #[props(default = VNode::empty())] toolbar: Element,
    #[props(default = VNode::empty())] filters: Element,
) -> Element {
    use crate::{
        api::Method,
        library::MediaCard,
        ui::{Button, ButtonVariant, InfiniteList},
    };
    let mut filter = crate::history::use_view_signal("filter", || "all".to_owned());
    let query = if filterable && filter() != "all" {
        query.push("media_type", filter())
    } else {
        query
    };
    let pager = use_paged::<crate::library::CardMedia>(path.clone(), query, revision);
    let state = (pager.state)();
    let ids = std::rc::Rc::new(state.items.iter().map(|m| m.id).collect::<Vec<_>>());
    let config = use_context::<crate::config::RuntimeConfig>();
    let mut remove = use_signal(|| None::<i64>);
    rsx! {div{class:"library-toolbar",
        {toolbar}
        if filterable{crate::ui::Select{id:"collection-media-filter",label:crate::i18n::t("Media type"),value:filter(),options:vec![crate::ui::Choice::new("all",crate::i18n::t("All media")),crate::ui::Choice::new("image",crate::i18n::t("Images")),crate::ui::Choice::new("video",crate::i18n::t("Videos"))],onchange:move |v|filter.set(v)}}
        if !config.presentation_mode{crate::library::SelectionControls{}}
        crate::library::DensityToggle{}
        Button{variant:ButtonVariant::Quiet,disabled:state.loading,onclick:move |_|pager.reload(),{crate::i18n::t("Refresh media")}}
    }
    {filters}
    if state.items.is_empty() && state.initialized && state.error.is_none(){p{{crate::i18n::t("No media found.")}}}
            InfiniteList{item_count:state.items.len(),has_more:pager.has_more(),loading:state.loading,error:state.error,cursor_key:pager.cursor_key(),onloadmore:move |_|pager.more(),
                div{class:"media-grid",aria_label:crate::i18n::t("Media gallery"),for media in state.items{div{key:"{media.id}",MediaCard{media:media.clone(),navigation_ids:ids.clone(),list_key:path.clone()}if person_id.is_some() && !config.presentation_mode{Button{variant:ButtonVariant::Quiet,onclick:move |_|remove.set(Some(media.id)),{crate::i18n::t("Unmatch from person")}}}}}}
            }
            crate::actions::ActionDialog{open:remove().is_some(),title:crate::i18n::t("Unmatch media from person?"),path:format!("/api/person/{}/media/{}/detach",person_id.unwrap_or_default(),remove().unwrap_or_default()),method:Method::Post,body:None,onclose:move |_|remove.set(None),ondone:move |_|ondetach.call(()),p{{crate::i18n::t("Remove this media appearance from the person? The media file is kept.")}}}
        }
}
