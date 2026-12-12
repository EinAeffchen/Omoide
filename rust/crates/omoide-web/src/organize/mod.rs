//! Albums, events, places, tags, highlights and geolocation workflows.
mod browse;
mod collections;
mod maps;
use crate::{
    interop::thumbnail_url,
    routes::Route,
    ui::{Button, ButtonVariant},
};
pub use browse::{HighlightsPage, PlacePage, PlacesPage, TagPage, TagsPage};
pub use collections::{AlbumPage, AlbumsPage, EventPage, EventsPage};
use dioxus::prelude::*;
pub use maps::{MapEditorPage, MapPage};

#[component]
fn CollectionCard(
    title: String,
    caption: String,
    to: Route,
    #[props(default)] cover: Option<String>,
) -> Element {
    rsx! {article{class:"collection-card",Link{to,if let Some(cover)=cover{img{src:thumbnail_url(&cover),alt:title.clone(),loading:"lazy"}}else{div{class:"collection-placeholder",aria_hidden:"true","◇"}}div{class:"collection-caption",h2{"{title}"}p{"{caption}"}}}}}
}
#[component]
fn ReadStatus(
    loading: bool,
    #[props(default)] error: Option<String>,
    onretry: EventHandler<()>,
) -> Element {
    rsx! {if loading{p{role:"status",{crate::i18n::t("Loading…")}}}if let Some(error)=error{div{role:"alert",p{"{error}"}Button{variant:ButtonVariant::Secondary,onclick:move |_|onretry.call(()),{crate::i18n::t("Retry")}}}}}
}
