use super::{Selection, use_library_store};
use crate::{
    api::{ApiClient, RequestAbort, tasks::Processor},
    config::RuntimeConfig,
    tasks::use_task_events,
    ui::{Button, ButtonVariant, Dialog, Icon, IconKind, TextField, Tone, use_toasts},
};
use dioxus::prelude::*;
use omoide_types::AlbumRead;

#[component]
pub fn SelectionControls() -> Element {
    let mut store = use_library_store();
    let selection = (store.selection)();
    // A labelled control beside the grid it affects (U4); the action bar
    // shows the count and actions once selecting.
    rsx! {button{r#type:"button",class:if selection.enabled{"ui-button primary select-toggle"}else{"ui-button secondary select-toggle"},aria_pressed:selection.enabled.to_string(),
        onclick:move |_|{let mut state=store.selection.write();state.enabled = !state.enabled;if !state.enabled{state.ids.clear();}},Icon{kind:if selection.enabled{IconKind::Check}else{IconKind::SelectBox}}
        if selection.enabled{{crate::i18n::t("Done")}}else{{crate::i18n::t("Select")}}
    }}
}

#[component]
pub fn SelectionActionBar() -> Element {
    let config = use_context::<RuntimeConfig>();
    let api = use_context::<ApiClient>();
    let mut store = use_library_store();
    let events = use_task_events(false);
    let toast = use_toasts();
    let count = store.selection.read().ids.len();
    let mut album_open = use_signal(|| false);
    let mut processors_open = use_signal(|| false);
    let mut ids = use_signal(Vec::<i64>::new);
    let mut selected = use_signal(|| vec!["faces".to_owned()]);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let mut new_name = use_signal(String::new);
    let mut created = use_signal(|| None::<AlbumRead>);
    let mut albums = use_resource(move || {
        let open = album_open();
        async move {
            if open {
                let abort = RequestAbort::new();
                api.albums(abort.signal()).await.map(Some)
            } else {
                Ok(None)
            }
        }
    });
    let add = use_callback(move |album_id: i64| {
        if *busy.peek() || config.presentation_mode {
            return;
        }
        busy.set(true);
        error.set(None);
        let ids = ids();
        spawn(async move {
            match api.add_to_album(album_id, ids).await {
                Ok(album) => {
                    toast.push(
                        Tone::Success,
                        crate::i18n::tr("Added to \"{0}\".", &[("0", album.name.to_string())]),
                    );
                    store.selection.set(Selection::default());
                    store.album_version += 1;
                    album_open.set(false);
                    new_name.set(String::new());
                    created.set(None);
                }
                Err(err) => error.set(Some(err.message)),
            }
            busy.set(false);
        });
    });
    let create_add = use_callback(move |_| {
        let name = new_name.peek().trim().to_owned();
        if name.is_empty() || *busy.peek() || config.presentation_mode {
            return;
        }
        busy.set(true);
        error.set(None);
        let ids = ids();
        let existing = created.peek().clone().filter(|a| a.name == name);
        spawn(async move {
            let album = match existing {
                Some(album) => Ok(album),
                None => api.create_album(&name).await,
            };
            match album {
                Ok(album) => {
                    created.set(Some(album.clone()));
                    match api.add_to_album(album.id, ids).await {
                        Ok(album) => {
                            toast.push(
                                Tone::Success,
                                crate::i18n::tr(
                                    "Added to \"{0}\".",
                                    &[("0", album.name.to_string())],
                                ),
                            );
                            store.selection.set(Selection::default());
                            store.album_version += 1;
                            album_open.set(false);
                            new_name.set(String::new());
                            created.set(None);
                        }
                        Err(err) => error.set(Some(crate::i18n::tr(
                            "Album created. Adding items failed: {0}",
                            &[("0", err.message.to_string())],
                        ))),
                    }
                }
                Err(err) => error.set(Some(err.message)),
            }
            busy.set(false);
        });
    });
    let run = use_callback(move |_| {
        if *busy.peek() || selected.peek().is_empty() || config.presentation_mode {
            return;
        }
        busy.set(true);
        error.set(None);
        let names = selected();
        let ids = ids();
        spawn(async move {
            match api.rerun_media(ids, names).await {
                Ok(_) => {
                    processors_open.set(false);
                    toast.push(Tone::Success, crate::i18n::text("Processing started."));
                    events.refresh();
                }
                Err(err) => error.set(Some(err.message)),
            }
            busy.set(false);
        });
    });
    rsx! {
        if !config.presentation_mode && count>0{
            div{class:"selection-bar",role:"toolbar",aria_label:crate::i18n::t("Selected media actions"),
                strong{{crate::i18n::tr("{0} selected", &[("0", format!("{:}", count))])}}
                Button{onclick:move |_|{ids.set(store.selection.read().ids.clone());error.set(None);album_open.set(true);},{crate::i18n::t("Add to Album")}}
                Button{onclick:move |_|{ids.set(store.selection.read().ids.clone());error.set(None);processors_open.set(true);},{crate::i18n::t("Rerun Processors")}}
                Button{variant:ButtonVariant::Quiet,onclick:move |_|store.selection.set(Selection::default()),{crate::i18n::t("Clear")}}
            }
        }
        Dialog{open:album_open(),title:crate::i18n::tr("Add {0} items to album", &[("0", format!("{:}", ids.read().len()))]),busy:busy(),onclose:move |_|album_open.set(false),
            if let Some(error)=error(){p{role:"alert","{error}"}}
            form{class:"library-toolbar",onsubmit:move |event|{event.prevent_default();create_add.call(());},
                TextField{id:"new-album-name",label:crate::i18n::t("New album name"),value:new_name(),disabled:busy(),oninput:move |value|new_name.set(value)}
                Button{kind:"submit",disabled:busy() || new_name.read().trim().is_empty(),{crate::i18n::t("Create and add")}}
            }
            if albums.pending(){p{role:"status",{crate::i18n::t("Loading albums…")}}}
            if let Some(Err(error))=albums(){p{role:"alert","{error}"}Button{onclick:move |_|albums.restart(),{crate::i18n::t("Retry albums")}}}
            if let Some(Ok(Some(albums)))=albums(){
                ul{class:"album-choices",for album in albums{li{key:"{album.id}",Button{variant:ButtonVariant::Secondary,disabled:busy(),onclick:move |_|add.call(album.id),"{album.name} ({album.media_count})"}}}}
            }
            div{class:"ui-dialog-actions",Button{disabled:busy(),onclick:move |_|album_open.set(false),{crate::i18n::t("Cancel")}}}
        }
        Dialog{open:processors_open(),title:crate::i18n::t("Rerun Processors"),busy:busy(),onclose:move |_|processors_open.set(false),
            p{{crate::i18n::tr("{0} items selected", &[("0", format!("{:}", ids.read().len()))])}}
            div{class:"processor-options",for processor in Processor::ALL{
                label{input{r#type:"checkbox",checked:selected.read().iter().any(|name|name==processor.key()),disabled:busy(),onchange:move |_|{let mut names=selected.write();if let Some(index)=names.iter().position(|name|name==processor.key()){names.remove(index);}else{names.push(processor.key().into());}}}"{processor.label()}"}
            }}
            if let Some(error)=error(){p{role:"alert","{error}"}}
            div{class:"ui-dialog-actions",Button{disabled:busy(),onclick:move |_|processors_open.set(false),{crate::i18n::t("Cancel")}}Button{disabled:busy() || selected.read().is_empty(),loading:busy(),onclick:move |_|run.call(()),{crate::i18n::t("Run")}}}
        }
    }
}
