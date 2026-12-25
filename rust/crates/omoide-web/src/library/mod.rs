//! Shared library grids, home widgets and app-wide media selection.
mod grid;
mod home;
mod model;
mod selection;
mod window;
use dioxus::prelude::*;
pub use grid::{CardMedia, CursorMediaGrid, MediaCard, MediaListPage, SelectableMediaTile};
pub(crate) use grid::{FILTER_KEYS, LIBRARY_SORTS, MediaFilters};
pub use home::HomePage;
pub use model::{MediaListState, duration_label};
pub fn model_widgets(
    saved: &[omoide_types::HomeWidgetSetting],
) -> Vec<omoide_types::HomeWidgetSetting> {
    model::merge_widgets(saved, None, None)
}
pub use selection::{SelectionActionBar, SelectionControls};
use std::{cell::RefCell, collections::HashMap, rc::Rc};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Selection {
    pub enabled: bool,
    pub ids: Vec<i64>,
}
impl Selection {
    pub fn toggle(&mut self, id: i64) {
        if let Some(index) = self.ids.iter().position(|value| *value == id) {
            self.ids.remove(index);
        } else {
            self.ids.push(id);
        }
    }
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MediaNavigation {
    pub key: String,
    pub ids: Vec<i64>,
    pub return_to: String,
}
#[derive(Clone)]
pub struct LibraryStore {
    pub cache: Rc<RefCell<HashMap<String, MediaListState>>>,
    pub selection: Signal<Selection>,
    pub favorites: Signal<HashMap<i64, bool>>,
    pub favorite_version: Signal<u64>,
    pub album_version: Signal<u64>,
    pub tag_version: Signal<u64>,
    pub navigation: Signal<MediaNavigation>,
}
impl LibraryStore {
    pub fn remove_media(&mut self, id: i64) {
        for list in self.cache.borrow_mut().values_mut() {
            list.items.retain(|m| m.id != id);
        }
        self.navigation.write().ids.retain(|value| *value != id);
        self.selection.write().ids.retain(|value| *value != id);
        self.favorites.write().remove(&id);
        self.favorite_version += 1;
        self.album_version += 1;
    }
    pub fn invalidate(&self, prefix: &str) {
        self.cache
            .borrow_mut()
            .retain(|key, _| !key.contains(&format!("\"collection\":\"{prefix}\"")));
    }
    pub fn set_favorite(&mut self, id: i64, value: bool) {
        self.favorites.write().insert(id, value);
        self.invalidate("favorites");
        for list in self.cache.borrow_mut().values_mut() {
            for item in &mut list.items {
                if item.id == id {
                    item.is_favorite = value;
                }
            }
        }
        self.favorite_version += 1;
    }
}
pub fn use_library_store() -> LibraryStore {
    use_context::<LibraryStore>()
}
#[component]
pub fn LibraryProvider(children: Element) -> Element {
    use_context_provider(|| LibraryStore {
        cache: Rc::new(RefCell::new(HashMap::new())),
        selection: Signal::new(Selection::default()),
        favorites: Signal::new(HashMap::new()),
        favorite_version: Signal::new(0),
        album_version: Signal::new(0),
        tag_version: Signal::new(0),
        navigation: Signal::new(MediaNavigation::default()),
    });
    rsx! {{children}}
}
/// Comfortable or compact card grids (U3). A UI preference like the theme, so
/// it lives in localStorage (`gridDensity`) and is applied before WASM boots.
#[component]
pub fn DensityToggle() -> Element {
    let mut compact = use_signal(|| preference("gridDensity").as_deref() == Some("compact"));
    let mut choose = move |value: bool| {
        compact.set(value);
        let name = if value { "compact" } else { "comfortable" };
        save_preference("gridDensity", name);
        apply_density(name);
    };
    rsx! {div{class:"density-toggle",role:"group",aria_label:crate::i18n::t("Card density"),
        button{r#type:"button",aria_pressed:(!compact()).to_string(),title:crate::i18n::t("Larger cards"),onclick:move |_|choose(false),{crate::i18n::t("Comfortable")}}
        button{r#type:"button",aria_pressed:compact().to_string(),title:crate::i18n::t("More cards per row"),onclick:move |_|choose(true),{crate::i18n::t("Compact")}}
    }}
}
fn apply_density(name: &str) {
    #[cfg(target_arch = "wasm32")]
    if let Some(root) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.document_element())
    {
        let _ = root.set_attribute("data-density", name);
    }
    #[cfg(not(target_arch = "wasm32"))]
    let _ = name;
}
pub(crate) fn preference(key: &str) -> Option<String> {
    #[cfg(target_arch = "wasm32")]
    {
        web_sys::window()?
            .local_storage()
            .ok()??
            .get_item(key)
            .ok()?
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = key;
        None
    }
}
pub(crate) fn save_preference(key: &str, value: &str) {
    #[cfg(target_arch = "wasm32")]
    if let Some(storage) = web_sys::window().and_then(|w| w.local_storage().ok().flatten()) {
        let _ = storage.set_item(key, value);
    }
    #[cfg(not(target_arch = "wasm32"))]
    let _ = (key, value);
}
pub fn scroll_y() -> f64 {
    #[cfg(target_arch = "wasm32")]
    {
        web_sys::window()
            .and_then(|w| w.scroll_y().ok())
            .unwrap_or(0.0)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        0.0
    }
}
pub fn scroll_to(y: f64) {
    #[cfg(target_arch = "wasm32")]
    if let Some(w) = web_sys::window() {
        w.scroll_to_with_x_and_y(0.0, y);
    }
    #[cfg(not(target_arch = "wasm32"))]
    let _ = y;
}
