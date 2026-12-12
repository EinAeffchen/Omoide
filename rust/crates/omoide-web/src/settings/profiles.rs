use crate::{
    api::{ApiClient, Method, Query},
    data::use_read,
    ui::{Button, ButtonVariant, DirectoryPickerButton, TextField},
};
use dioxus::prelude::*;
use omoide_types::{ProfileHealth, ProfilesResponse};
use serde_json::json;

#[component]
pub fn Profiles(mut selected: Signal<Option<String>>, mut active: Signal<String>) -> Element {
    let api = use_context::<ApiClient>();
    let events = crate::tasks::use_task_events(true);
    let mut revision = use_signal(|| 0_u64);
    let mut profiles =
        use_read::<ProfilesResponse>("/api/config/profiles".into(), Query::default(), revision());
    let health = use_read::<ProfileHealth>(
        "/api/config/profile-health".into(),
        Query::default(),
        revision(),
    );
    use_effect(move || {
        if let Some(Ok(profiles)) = profiles() {
            active.set(profiles.active_path.clone());
            if selected.peek().is_none() {
                selected.set(Some(profiles.active_path));
            }
        }
    });
    let mut path = use_signal(String::new);
    let mut name = use_signal(|| "My Library".to_owned());
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let mut message = use_signal(|| None::<String>);
    let snapshot = events.snapshot.read();
    let blocked =
        !snapshot.initialized() || snapshot.error.is_some() || !snapshot.active.is_empty();
    drop(snapshot);
    let action = use_callback(move |(kind, path): (String, String)| {
        if blocked || *busy.peek() || path.trim().is_empty() {
            return;
        }
        busy.set(true);
        error.set(None);
        let name = name();
        spawn(async move {
            let result = api
                .action(
                    Method::Post,
                    &format!("/api/config/profiles/{kind}"),
                    Some(if kind == "remove" {
                        json!({"path":path})
                    } else {
                        json!({"path":path,"name":name})
                    }),
                )
                .await;
            busy.set(false);
            match result {
                Ok(_) => {
                    if kind == "create" {
                        super::reload_interface(crate::i18n::text("Profile created."));
                    } else {
                        if kind == "add" {
                            selected.set(Some(path));
                        } else {
                            selected.set(Some(active()));
                        }
                        revision += 1;
                        message.set(Some(
                            if kind == "add" {
                                crate::i18n::text("Profile added. Select it and Save to switch.")
                            } else {
                                crate::i18n::text("Profile removed from the list. Its files are kept.")
                            }
                            .into(),
                        ));
                    }
                }
                Err(e) => error.set(Some(e.message)),
            }
        });
    });
    rsx! {section{aria_label:crate::i18n::t("Profiles"),h2{{crate::i18n::t("Active Profile")}}p{class:"setting-path","{active}"}
        if let Some(Ok(health))=health(){if !health.active_exists || !health.has_db{p{role:"alert",{crate::i18n::t("The active profile looks missing or empty. Enter its new location below, select it, then Save to relink.")}}}}
        if blocked{p{role:"status",{crate::i18n::t("Profile changes are unavailable while processing is active or task status is unknown.")}}Button{variant:ButtonVariant::Quiet,onclick:move |_|events.refresh(),{crate::i18n::t("Refresh task status")}}}
        if let Some(error)=error(){p{role:"alert","{error}"}}if let Some(message)=message(){p{role:"status","{message}"}}
        if let Some(Err(e))=profiles(){p{role:"alert","{e}"}Button{variant:ButtonVariant::Secondary,onclick:move |_|profiles.restart(),{crate::i18n::t("Retry profiles")}}}
        if let Some(Ok(profiles))=profiles(){h2{{crate::i18n::t("All Profiles")}}for profile in profiles.profiles{div{class:"profile-entry",key:"{profile.path}",label{input{r#type:"radio",name:"settings-profile",aria_label:crate::i18n::tr("Select profile {0}", &[("0", profile.name.to_string())]),checked:selected.read().as_deref()==Some(profile.path.as_str()),disabled:blocked || busy(),onchange:{let path=profile.path.clone();move |_|selected.set(Some(path.clone()))}}strong{"{profile.name}"}span{class:"setting-path","{profile.path}"}}Button{variant:ButtonVariant::Quiet,disabled:blocked || busy() || profile.path==profiles.active_path,onclick:{let path=profile.path.clone();move |_|action.call(("remove".into(),path.clone()))},{crate::i18n::tr("Remove profile {0}", &[("0", profile.name.to_string())])}}}}}
        if selected.read().as_ref().is_some_and(|path|path!=&active()){p{role:"status",{crate::i18n::t("The selected profile becomes active when you Save.")}}}
        fieldset{disabled:blocked || busy(),class:"action-fields",h2{{crate::i18n::t("Add or create a profile")}}TextField{id:"new-profile-name",label:crate::i18n::t("Profile name"),value:name(),oninput:move |v|name.set(v)}TextField{id:"new-profile-path",label:crate::i18n::t("Profile directory"),value:path(),oninput:move |v|path.set(v),hint:crate::i18n::t("Enter an absolute path, or browse in the desktop app.")}DirectoryPickerButton{disabled:blocked || busy(),onselect:move |v|path.set(v)}div{class:"library-toolbar",Button{disabled:path.read().trim().is_empty(),onclick:move |_|action.call(("add".into(),path())),{crate::i18n::t("Add Existing")}}Button{disabled:path.read().trim().is_empty() || name.read().trim().is_empty(),onclick:move |_|action.call(("create".into(),path())),{crate::i18n::t("Create profile")}}Button{variant:ButtonVariant::Secondary,disabled:path.read().trim().is_empty(),onclick:move |_|selected.set(Some(path().trim().to_owned())),{crate::i18n::t("Select relocated profile")}}}}
    }}
}
