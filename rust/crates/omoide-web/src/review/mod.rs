//! Filtered maintenance lists with frozen, acknowledged mutations.
mod duplicates;
mod files;
mod lists;
use crate::{
    actions::ActionDialog,
    api::Method,
    config::RuntimeConfig,
    interop::thumbnail_url,
    library::{CardMedia, MediaNavigation, use_library_store},
    routes::{Route, RouteQuery},
    ui::{Button, ButtonVariant},
};
use dioxus::prelude::*;
pub use duplicates::DuplicatesPage;
pub use files::{BrokenPage, MissingPage};
pub use lists::ReviewPage;
use serde_json::{Value, json};

pub const ACTIONS: [(&str, &str); 3] = [
    ("DELETE_FILES", "Delete files"),
    ("DELETE_RECORDS", "Remove records"),
    ("BLACKLIST_RECORDS", "Blacklist"),
];
fn copy(action: &str) -> (&'static str, &'static str) {
    match action {
        "DELETE_FILES" => (
            crate::i18n::text("Delete files from disk"),
            crate::i18n::text(
                "Permanently delete these files from disk and remove their library records. This cannot be undone.",
            ),
        ),
        "DELETE_RECORDS" => (
            crate::i18n::text("Remove records"),
            crate::i18n::text(
                "Remove the library records? Files stay on disk and may be re-imported by a future scan.",
            ),
        ),
        _ => (
            crate::i18n::text("Blacklist items"),
            crate::i18n::text(
                "Blacklist these paths and remove their records? Files stay on disk and will not be imported again.",
            ),
        ),
    }
}
pub use crate::ui::format_bytes as bytes;
pub fn toggle(mut selected: Signal<Vec<i64>>, id: i64) {
    let mut ids = selected.write();
    if let Some(index) = ids.iter().position(|v| *v == id) {
        ids.remove(index);
    } else {
        ids.push(id);
    }
}

/// Deletion responses give counts, not a complete list of successful IDs.
/// Invalidate cached searches/grids after acknowledgement, including partial writes.
fn use_invalidate_media() -> Callback<()> {
    let mut library = use_library_store();
    let mut search = crate::search::use_search_store();
    use_callback(move |_| {
        library.cache.borrow_mut().clear();
        search.invalidate_media();
        library.favorite_version += 1;
        library.album_version += 1;
        library.tag_version += 1;
    })
}
#[component]
pub fn MaintenanceNav() -> Element {
    let current = use_route::<Route>();
    rsx! {nav{class:"maintenance-nav",aria_label:crate::i18n::t("Maintenance categories"),for (label,to) in [(crate::i18n::text("Duplicates"),Route::Duplicates{}),(crate::i18n::text("Missing Files"),Route::MissingFiles{}),(crate::i18n::text("Blurry Images"),Route::Blurry{}),(crate::i18n::text("Untagged Media"),Route::Untagged{}),(crate::i18n::text("Short Videos"),Route::ShortVideos{}),(crate::i18n::text("Low Resolution"),Route::LowResolution{}),(crate::i18n::text("No EXIF Date"),Route::NoExifDate{}),(crate::i18n::text("Broken Media"),Route::BrokenMedia{})]{Link{class:if to==current{"active"}else{""},to,{crate::i18n::t(label)}}}}}
}
#[component]
pub fn ResolveToolbar(
    path: String,
    filters: Value,
    selected: Signal<Vec<i64>>,
    total: i64,
    visible: Vec<i64>,
    shown_size: i64,
    onresolved: EventHandler<Value>,
) -> Element {
    let config = use_context::<RuntimeConfig>();
    let invalidate = use_invalidate_media();
    let mut selected = selected;
    let mut action = use_signal(String::new);
    let mut all = use_signal(|| false);
    let mut frozen = use_signal(|| Value::Null);
    let mut count = use_signal(|| 0_i64);
    let request = use_callback(move |(kind, every): (String, bool)| {
        if config.presentation_mode {
            return;
        }
        let ids = selected.peek().clone();
        let n = if every { total } else { ids.len() as i64 };
        if n == 0 {
            return;
        }
        let mut body = filters.clone();
        body["action"] = json!(kind);
        if every {
            body["select_all"] = json!(true);
        } else {
            body["media_ids"] = json!(ids);
        }
        frozen.set(body);
        count.set(n);
        all.set(every);
        action.set(kind);
    });
    let (title, message) = copy(&action());
    rsx! {div{class:"review-toolbar",role:"toolbar",aria_label:crate::i18n::t("Review actions"),p{{crate::i18n::tr("{0} matching · {1} shown · {2} · {3} selected", &[("0", format!("{:}", total)), ("1", format!("{:}", visible.len())), ("2", bytes(shown_size).to_string()), ("3", format!("{:}", selected.read().len()))])}}
        if !config.presentation_mode{div{class:"library-toolbar",Button{variant:ButtonVariant::Quiet,disabled:visible.is_empty(),onclick:move |_|selected.set(visible.clone()),{crate::i18n::t("Select visible")}}Button{variant:ButtonVariant::Quiet,disabled:selected.read().is_empty(),onclick:move |_|selected.set(vec![]),{crate::i18n::t("Clear selection")}}
            for (key,label) in ACTIONS{Button{variant:if key=="DELETE_FILES"{ButtonVariant::Danger}else{ButtonVariant::Secondary},disabled:selected.read().is_empty(),onclick:move |_|request.call((key.into(),false)),{crate::i18n::t(label)}}}
            details{class:"review-all",summary{{crate::i18n::tr("All {0} matching", &[("0", format!("{:}", total))])}}div{class:"library-toolbar",for (key,label) in ACTIONS{Button{variant:ButtonVariant::Danger,disabled:total==0,onclick:move |_|request.call((key.into(),true)),{crate::i18n::tr("{0} — all matching", &[("0", crate::i18n::t(label))])}}}}}
        }}
        ActionDialog{open:!action().is_empty(),title,method:Method::Post,path,body:Some(frozen()),destructive:true,onclose:move |_|action.set(String::new()),ondone:move |value:Value|{if value["removed"].as_i64().unwrap_or_default()>0{invalidate.call(());}selected.set(vec![]);onresolved.call(value);},p{{crate::i18n::tr("{0} items ", &[("0", format!("{:}", count))])} if all(){{crate::i18n::t("matching the frozen filters.")}}else{{crate::i18n::t("selected.")}}}p{"{message}"}}
    }}
}
#[component]
pub fn ReviewTile(
    #[props(into)] media: CardMedia,
    selected: bool,
    ontoggle: EventHandler<i64>,
    caption: String,
    #[props(default)] ids: Vec<i64>,
    #[props(default)] radio_group: Option<String>,
) -> Element {
    let config = use_context::<RuntimeConfig>();
    let mut library = use_library_store();
    let nav = use_navigator();
    let route = use_route::<Route>();
    let id = media.id;
    rsx! {article{class:if selected{"review-tile selected"}else{"review-tile"},"data-review-id":"{id}",
        a{href:format!("/medium/{id}"),aria_label:crate::i18n::tr("Open {0}", &[("0", media.filename.to_string())]),onclick:move |e|{if !e.modifiers().ctrl() && !e.modifiers().meta(){e.prevent_default();library.navigation.set(MediaNavigation{key:"review".into(),ids:ids.clone(),return_to:route.to_string()});nav.push(Route::MediaDetail{id:id.to_string(),params:RouteQuery::default()});}},crate::ui::Thumbnail{media_id:Some(id),src:thumbnail_url(media.thumbnail_path.as_deref().unwrap_or(&format!("{}.jpg",id))),alt:media.filename.clone()}}
        div{class:"review-caption",if !config.presentation_mode{label{input{r#type:if radio_group.is_some(){"radio"}else{"checkbox"},name:radio_group.clone(),checked:selected,aria_label:format!("{} {}",if radio_group.is_some(){crate::i18n::t("Keep")}else{crate::i18n::t("Select")},media.filename),onchange:move |_|ontoggle.call(id)}if radio_group.is_some(){{crate::i18n::t("Keep this one")}}else{{crate::i18n::t("Select")}}}}
            p{title:media.path.clone(),"{media.filename}"}p{"{caption}"}p{class:"review-path","{media.path}"}
        }
    }}
}
