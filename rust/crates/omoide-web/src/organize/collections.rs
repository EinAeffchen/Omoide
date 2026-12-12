use super::{CollectionCard, ReadStatus};
use crate::{
    actions::ActionDialog,
    api::{Method, Query},
    config::RuntimeConfig,
    data::{PagedMedia, use_paged, use_read},
    library::use_library_store,
    routes::{Route, RouteQuery},
    ui::{Button, ButtonVariant, InfiniteList, TextField},
};
use dioxus::prelude::*;
use omoide_types::{AlbumRead, EventRead};
use serde_json::json;

#[component]
pub fn AlbumsPage() -> Element {
    let config = use_context::<RuntimeConfig>();
    let mut library = use_library_store();
    let mut data = use_read::<Vec<AlbumRead>>(
        "/api/albums".into(),
        Query::default(),
        (library.album_version)(),
    );
    let mut open = use_signal(|| false);
    let mut name = use_signal(String::new);
    rsx! {document::Title{{crate::i18n::t("Albums · Omoide")}}section{class:"page",h1{{crate::i18n::t("Albums")}}
        if !config.presentation_mode{Button{onclick:move |_|{name.set(String::new());open.set(true);},{crate::i18n::t("New Album")}}}
        ReadStatus{loading:data.pending(),error:data().and_then(Result::err).map(|e|e.message),onretry:move |_|data.restart()}
        if let Some(Ok(albums))=data(){if albums.is_empty(){p{{crate::i18n::t("No albums yet. Create an album, then add media via Select Mode.")}}}div{class:"collection-grid",for album in albums{CollectionCard{key:"{album.id}",title:album.name,caption:crate::i18n::tr("{0} items", &[("0", format!("{:}", album.media_count))]),cover:album.cover_thumbnail,to:Route::AlbumDetail{id:album.id.to_string()}}}}}
        ActionDialog{open:open(),title:crate::i18n::t("New Album"),method:Method::Post,path:"/api/albums",body:Some(json!({"name":name().trim()})),valid:!name.read().trim().is_empty(),confirm_label:crate::i18n::t("Create album"),onclose:move |_|open.set(false),ondone:move |_|library.album_version+=1,TextField{id:"album-name",label:crate::i18n::t("Album name"),value:name(),oninput:move |v|name.set(v)}}
    }}
}
#[component]
pub fn AlbumPage(id: String) -> Element {
    match id.parse::<i64>() {
        Ok(id) => rsx! {for key in [id]{AlbumDetail{key:"{key}",id}}},
        Err(_) => rsx! {section{class:"page",h1{{crate::i18n::t("Album")}}p{role:"alert",{crate::i18n::t("Invalid album ID.")}}}},
    }
}
#[component]
fn AlbumDetail(id: i64) -> Element {
    let config = use_context::<RuntimeConfig>();
    let nav = use_navigator();
    let mut library = use_library_store();
    let mut revision = use_signal(|| 0_u64);
    let mut data = use_read::<AlbumRead>(
        format!("/api/albums/{id}"),
        Query::default(),
        revision() + (library.album_version)(),
    );
    let mut action = use_signal(String::new);
    let mut name = use_signal(String::new);
    let mut frozen = use_signal(Vec::<i64>::new);
    let mut notice = use_signal(String::new);
    let (method, path, body) = match action().as_str() {
        "remove" => (
            Method::Delete,
            format!("/api/albums/{id}/media"),
            Some(json!({"media_ids":frozen()})),
        ),
        "delete" => (Method::Delete, format!("/api/albums/{id}"), None),
        _ => (
            Method::Patch,
            format!("/api/albums/{id}"),
            Some(json!({"name":name().trim()})),
        ),
    };
    rsx! {document::Title{{crate::i18n::t("Album · Omoide")}}section{class:"page",
        ReadStatus{loading:data.pending(),error:data().and_then(Result::err).map(|e|e.message),onretry:move |_|data.restart()}
        if let Some(Ok(album))=data(){h1{"{album.name}"}p{{crate::i18n::tr("{0} items", &[("0", format!("{:}", album.media_count))])}}
            if !config.presentation_mode{div{class:"library-toolbar",Button{onclick:move |_|{library.selection.write().enabled=true;nav.push(Route::Images{params:RouteQuery::default()});},{crate::i18n::t("Add media")}}Button{variant:ButtonVariant::Secondary,onclick:move |_|{name.set(album.name.clone());action.set("rename".into());},{crate::i18n::t("Rename album")}}Button{variant:ButtonVariant::Danger,onclick:move |_|action.set("delete".into()),{crate::i18n::t("Delete album")}}if !library.selection.read().ids.is_empty(){Button{variant:ButtonVariant::Secondary,onclick:move |_|{frozen.set(library.selection.peek().ids.clone());action.set("remove".into());},{crate::i18n::t("Remove selected from album")}}}}}
            if !notice().is_empty(){p{role:"status","{notice}"}}
            PagedMedia{path:format!("/api/albums/{id}/media"),revision:revision()}
        }
        ActionDialog{open:!action().is_empty(),title:match action().as_str(){"remove"=>crate::i18n::text("Remove selected from album?"),"delete"=>crate::i18n::text("Delete album?"),_=>crate::i18n::text("Rename album")},method,path,body,valid:action()!="rename" || !name.read().trim().is_empty(),destructive:action()=="delete",onclose:move |_|action.set(String::new()),ondone:move |_|{let kind=action();library.album_version+=1;if kind=="delete"{nav.replace(Route::Albums{});}else{revision+=1;if kind=="remove"{library.selection.write().ids.clear();notice.set(crate::i18n::text("Removed from album.").into());}}},
            if action()=="rename"{TextField{id:"rename-album",label:crate::i18n::t("Album name"),value:name(),oninput:move |v|name.set(v)}}else{p{if action()=="delete"{{crate::i18n::t("Delete this album? Media files are kept.")}}else{{crate::i18n::t("Remove the selected media from this album? Media files are kept.")}}}}
        }
    }}
}
#[component]
pub fn EventsPage() -> Element {
    let config = use_context::<RuntimeConfig>();
    if !config.events_enabled {
        return rsx! {section{class:"page",h1{{crate::i18n::t("Events disabled!")}}}};
    }
    rsx! {EventsList{}}
}
#[component]
fn EventsList() -> Element {
    let config = use_context::<RuntimeConfig>();
    let events = crate::tasks::use_task_events(true);
    let version = events.snapshot.read().version(&["build_events"]);
    let pager = use_paged::<EventRead>("/api/events".into(), Query::default(), version);
    let state = (pager.state)();
    let mut launch = use_signal(|| false);
    let mut notice = use_signal(String::new);
    rsx! {document::Title{{crate::i18n::t("Events · Omoide")}}section{class:"page",h1{{crate::i18n::t("Events")}}
        if !config.presentation_mode{Button{variant:ButtonVariant::Secondary,onclick:move |_|launch.set(true),{crate::i18n::t("Rebuild events")}}}
        if !notice().is_empty(){p{role:"status","{notice}"}}
        if state.items.is_empty() && state.initialized{p{{crate::i18n::t("No events yet. Rebuild events to cluster your library into trips and moments. Run geocoding first for named events.")}}}
        InfiniteList{item_count:state.items.len(),has_more:pager.has_more(),loading:state.loading,error:state.error,cursor_key:pager.cursor_key(),onloadmore:move |_|pager.more(),div{class:"collection-grid",for event in state.items{CollectionCard{key:"{event.id}",title:event.title.filter(|t|!t.is_empty()).unwrap_or_else(||crate::i18n::text("Event").into()),caption:crate::i18n::tr("{0} – {1} · {2} items", &[("0", format!("{:}", event.start_at.0.date())), ("1", format!("{:}", event.end_at.0.date())), ("2", format!("{:}", event.media_count))]),cover:event.cover_thumbnail,to:Route::EventDetail{id:event.id.to_string()}}}}}
        ActionDialog{open:launch(),title:crate::i18n::t("Rebuild events"),path:"/api/tasks/build_events",method:Method::Post,onclose:move |_|launch.set(false),ondone:move |_|{notice.set(crate::i18n::text("Event clustering started. This page refreshes when done.").into());events.refresh();},p{{crate::i18n::t("Rebuild automatic trips and moments from your library?")}}}
    }}
}
#[component]
pub fn EventPage(id: String) -> Element {
    let config = use_context::<RuntimeConfig>();
    if !config.events_enabled {
        return rsx! {section{class:"page",h1{{crate::i18n::t("Events disabled!")}}}};
    }
    match id.parse::<i64>() {
        Ok(id) => rsx! {for key in [id]{EventDetail{key:"{key}",id}}},
        Err(_) => rsx! {section{class:"page",h1{{crate::i18n::t("Event")}}p{role:"alert",{crate::i18n::t("Invalid event ID.")}}}},
    }
}
#[component]
fn EventDetail(id: i64) -> Element {
    let config = use_context::<RuntimeConfig>();
    let nav = use_navigator();
    let mut library = use_library_store();
    let mut revision = use_signal(|| 0_u64);
    let mut data = use_read::<EventRead>(format!("/api/events/{id}"), Query::default(), revision());
    let mut action = use_signal(String::new);
    let mut name = use_signal(String::new);
    rsx! {document::Title{{crate::i18n::t("Event · Omoide")}}section{class:"page",
        ReadStatus{loading:data.pending(),error:data().and_then(Result::err).map(|e|e.message),onretry:move |_|data.restart()}
        if let Some(Ok(event))=data(){h1{{event.title.clone().filter(|t|!t.is_empty()).unwrap_or_else(||crate::i18n::text("Event").into())}}p{{crate::i18n::tr("{0} – {1} · {2} items", &[("0", format!("{:}", event.start_at.0.date())), ("1", format!("{:}", event.end_at.0.date())), ("2", format!("{:}", event.media_count))])}}
            if !config.presentation_mode{div{class:"library-toolbar",Button{variant:ButtonVariant::Secondary,onclick:move |_|{name.set(event.title.clone().unwrap_or_default());action.set("rename".into());},{crate::i18n::t("Rename event")}}Button{onclick:move |_|action.set("convert".into()),{crate::i18n::t("Convert to album")}}}}
            PagedMedia{path:format!("/api/events/{id}/media"),revision:revision()}
        }
        ActionDialog{open:!action().is_empty(),title:if action()=="rename"{crate::i18n::t("Rename event")}else{crate::i18n::t("Convert event to album?")},method:if action()=="rename"{Method::Patch}else{Method::Post},path:if action()=="rename"{format!("/api/events/{id}")}else{format!("/api/events/{id}/convert-to-album")},body:Some(if action()=="rename"{json!({"title":name().trim()})}else{json!({"name":null})}),valid:action()!="rename" || !name.read().trim().is_empty(),onclose:move |_|action.set(String::new()),ondone:move |value:serde_json::Value|{if action()=="convert"{library.album_version+=1;if let Some(id)=value["id"].as_i64(){nav.push(Route::AlbumDetail{id:id.to_string()});}}else{revision+=1;}},
            if action()=="rename"{TextField{id:"event-name",label:crate::i18n::t("Event title"),value:name(),oninput:move |v|name.set(v)}}else{p{{crate::i18n::t("Create a regular album containing this event's media? The automatic event will be removed. Media files are kept.")}}}
        }
    }}
}
