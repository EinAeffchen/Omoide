//! Configuration stays in AppSettings/config.yaml. Browser storage holds only
//! the one-shot success notification shown after reloading runtime contexts.
mod clip;
mod fields;
mod model;
mod profiles;
mod sections;
use crate::{
    api::{ApiClient, Method, Query},
    config::RuntimeConfig,
    data::use_read,
    ui::{Button, ButtonVariant, Choice, Tabs},
};
use dioxus::prelude::*;
use omoide_types::{AppSettings, VersionUpdate};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

pub fn reload_interface(message: &str) {
    #[cfg(target_arch = "wasm32")]
    if let Some(window) = web_sys::window() {
        if let Ok(Some(storage)) = window.session_storage() {
            let _ = storage.set_item("omoide.settings.notice", message);
        }
        let _ = window.location().reload();
    }
    #[cfg(not(target_arch = "wasm32"))]
    let _ = message;
}
fn take_notice() -> String {
    #[cfg(target_arch = "wasm32")]
    if let Some(storage) = web_sys::window().and_then(|w| w.session_storage().ok().flatten()) {
        let message = storage
            .get_item("omoide.settings.notice")
            .ok()
            .flatten()
            .unwrap_or_default();
        let _ = storage.remove_item("omoide.settings.notice");
        return message;
    }
    String::new()
}
#[component]
pub fn ConfigurationPage() -> Element {
    let config = use_context::<RuntimeConfig>();
    if config.presentation_mode {
        return rsx! {section{class:"page",h1{{crate::i18n::t("Read-only mode")}}}};
    }
    rsx! {ConfigurationForm{}}
}
#[component]
fn ConfigurationForm() -> Element {
    let api = use_context::<ApiClient>();
    let events = crate::tasks::use_task_events(true);
    let mut remote = use_read::<AppSettings>("/api/config/".into(), Query::default(), 0);
    let mut release = use_read::<VersionUpdate>("/api/version/update".into(), Query::default(), 0);
    let mut draft = use_signal(|| Value::Null);
    let mut saved = use_signal(|| Value::Null);
    let mut acknowledged = use_signal(HashSet::<String>::new);
    let mut errors = use_signal(HashMap::<String, String>::new);
    let mut revision = use_signal(|| 0_u64);
    let mut tab = crate::history::use_view_signal("tab", || "general".to_owned());
    let mut face_mode = crate::history::use_view_signal("face_mode", || "presets".to_owned());
    let selected_profile = use_signal(|| None::<String>);
    let active_profile = use_signal(String::new);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let notice = use_signal(take_notice);
    use_effect(move || {
        if draft.peek().is_null()
            && let Some(Ok(config)) = remote()
        {
            let value = serde_json::to_value(config).expect("settings serialize");
            face_mode.set(
                if value["face_recognition"]["preset"] == "custom" {
                    "manual"
                } else {
                    "presets"
                }
                .into(),
            );
            saved.set(value.clone());
            draft.set(value);
            acknowledged.write().clear();
            errors.write().clear();
            revision += 1;
        }
    });
    let definitions = use_hook(model::fields);
    let config = draft();
    let docker = config["general"]["is_docker"] == true;
    let switching = selected_profile
        .read()
        .as_ref()
        .is_some_and(|path| !active_profile.read().is_empty() && path != &active_profile());
    let tasks_blocked = events.snapshot.read().blocks_profile_changes();
    let tasks_unknown = events.snapshot.read().error.is_some();
    let tasks_loaded = events.snapshot.read().initialized();
    let save = use_callback(move |_| {
        if *busy.peek() || !errors.peek().is_empty() {
            return;
        }
        if tasks_blocked {
            error.set(Some(
                crate::i18n::text("Profile changes are unavailable while processing is active or task status is unknown.").into(),
            ));
            return;
        }
        let mut snapshot = draft();
        model::sanitize_dirs(&mut snapshot);
        let current = model::paths(&snapshot);
        let removed = model::paths(&saved())
            .into_iter()
            .filter(|v| !current.contains(v))
            .collect::<Vec<_>>();
        if removed.iter().any(|v| !acknowledged.peek().contains(v)) {
            error.set(Some(crate::i18n::text("Removing a saved media directory requires acknowledgement. Use its Remove directory button and confirm the warning first.").into()));
            return;
        }
        if let Err(e) = serde_json::from_value::<AppSettings>(snapshot.clone()) {
            error.set(Some(crate::i18n::tr(
                "Check your settings: {0}",
                &[("0", format!("{:}", e))],
            )));
            return;
        }
        let target = selected_profile().filter(|_| switching);
        let switch_only = target.is_some() && draft() == saved();
        let expected_profile = saved.read()["general"]["data_dir"]
            .as_str()
            .map(str::to_owned);
        busy.set(true);
        error.set(None);
        spawn(async move {
            let result = async {
                if !switch_only {
                    let value = api.action(Method::Post, "/api/config/", Some(json!({
                        "settings": snapshot, "acknowledge_media_dir_removals": !removed.is_empty(),
                        "expected_profile": expected_profile
                    }))).await.map_err(|error| error.message)?;
                    saved.set(value.clone());
                    draft.set(value);
                }
                if let Some(path) = target {
                    api.action(
                        Method::Post,
                        "/api/config/profiles/switch",
                        Some(json!({"path": path})),
                    )
                    .await
                    .map_err(|error| {
                        if switch_only {
                            error.message
                        } else {
                            crate::i18n::tr(
                                "Configuration saved. Profile switch failed: {0}",
                                &[("0", error.message.to_string())],
                            )
                        }
                    })?;
                }
                Ok(())
            }
            .await;
            busy.set(false);
            match result {
                Ok(()) => reload_interface(crate::i18n::text(
                    "Configuration saved and reloaded successfully!",
                )),
                Err(e) => error.set(Some(e)),
            }
        });
    });
    let presentation = config["general"]["presentation_mode"].to_string();
    let sections = (!docker)
        .then(|| Choice::new("profiles", crate::i18n::text("Profiles")))
        .into_iter()
        .chain(
            [
                ("general", crate::i18n::text("General")),
                ("widgets", crate::i18n::text("Widgets")),
                ("events", crate::i18n::text("Events")),
                ("scan", crate::i18n::text("Scan")),
                ("ai", crate::i18n::text("AI")),
                ("tagging", crate::i18n::text("Tagging")),
                ("face_recognition", crate::i18n::text("Face Recognition")),
                ("duplicates", crate::i18n::text("Duplicates")),
                ("video", crate::i18n::text("Video")),
                ("processors", crate::i18n::text("Processors")),
            ]
            .into_iter()
            .map(|(id, label)| Choice::new(id, label)),
        )
        .collect();
    rsx! {document::Title{{crate::i18n::t("Configuration · Omoide")}}section{class:"page configuration-page",h1{{crate::i18n::t("Configuration")}}
        if !notice().is_empty(){p{role:"status","{notice}"}}
        if let Some(error)=error(){p{role:"alert","{error}"}}
        if let Some(Err(e))=remote(){p{role:"alert","{e}"}Button{variant:ButtonVariant::Secondary,onclick:move |_|remote.restart(),{crate::i18n::t("Retry configuration")}}}
        if remote.pending(){p{role:"status",{crate::i18n::t("Loading configuration…")}}}
        if let Some(Err(e))=release(){p{role:"alert",{crate::i18n::tr("Update check: {0}", &[("0", format!("{:}", e))])}}Button{variant:ButtonVariant::Quiet,onclick:move |_|release.restart(),{crate::i18n::t("Retry update check")}}}
        if let Some(Ok(release))=release(){match release{VersionUpdate::Disabled(info)=>rsx!{p{class:"setting-help",{crate::i18n::tr("Version {0}. Update checking is disabled.", &[("0", info.current_version.to_string())])}}},VersionUpdate::Checked(info)=>rsx!{p{class:"setting-help",{crate::i18n::tr("Version {0}", &[("0", info.current_version.to_string())])}}if let Some(error)=info.error{p{role:"alert",{crate::i18n::tr("Update check: {0}", &[("0", error.to_string())])}}}if info.update_available{p{role:"status",{crate::i18n::tr("A new version is available: {0}.", &[("0", info.latest_version.as_deref().unwrap_or_default().to_string())])}}if let Some(url)=info.release_url.filter(|v|v.starts_with("https://")){a{href:url,target:"_blank",rel:"noopener noreferrer",{crate::i18n::t("View release")}}}}}}}
        if !config.is_null(){
            fieldset{class:"action-fields",disabled:busy(),Tabs{id:"configuration-tabs",label:crate::i18n::t("Configuration sections"),selected:tab(),options:sections,onchange:move |value|tab.set(value)}
                div{class:"configuration-panel",role:"tabpanel",match tab().as_str(){
                    "profiles"=>rsx!{profiles::Profiles{selected:selected_profile,active:active_profile}},
                    "widgets"=>rsx!{sections::Widgets{draft}},
                    "face_recognition"=>rsx!{sections::FaceSettings{draft,errors,definitions:definitions.iter().filter(|f|f.section=="face_recognition").cloned().collect(),mode:face_mode,revision:revision()}},
                    "processors"=>rsx!{sections::Processors{draft,errors,definitions:definitions.iter().filter(|f|f.processor).cloned().collect()}},
                    _=>rsx!{if tab()=="general"{p{{crate::i18n::tr("Read Only (Presentation Mode) is controlled by the server environment. Current: {0}.", &[("0", presentation.to_string())])}}if !docker{sections::MediaDirectories{draft,acknowledged}}}
                        if tab()=="ai"{
                            clip::ClipSettings{blocked:tasks_blocked}
                            section{class:"settings-fields",
                                h2{{crate::i18n::t("Text search strictness")}}
                                p{class:"setting-help",{crate::i18n::t("Higher values return fewer matches. Leave a field empty to use the model default shown.")}}
                                for model in omoide_types::ClipModel::ALL {
                                    clip::SearchOverride{key:"{model}-{revision()}",model,draft,errors}
                                }
                            }
                        }
                        div{class:"settings-fields",for field in definitions.iter().filter(|f|!f.processor && f.section==tab() && model::show_field(f,&config,&face_mode())){fields::SettingField{key:"{field.key}-{revision()}",field:field.clone(),draft,errors}}}
                        if tab()=="video"{sections::VideoOptions{draft}}
                        if tab()=="tagging" && config["tagging"]["backend"]=="hybrid"{sections::RamStatus{enabled:config["tagging"]["auto_tagging"]==true && config["tagging"]["ram_model_path"].as_str().is_none_or(|v|v.trim().is_empty())}}
                    },
                }}
                if !errors.read().is_empty(){p{role:"alert",{crate::i18n::t("Correct invalid fields before saving.")}}}
                div{class:"settings-save",
                    if tasks_unknown{p{class:"settings-blocked",role:"status",{crate::i18n::t("Profile changes are unavailable while processing is active or task status is unknown.")}}}
                    else if tasks_blocked && tasks_loaded{p{class:"settings-blocked",role:"status",{crate::i18n::t("Configuration changes are blocked while tasks are queued or active, or another update is in progress. Wait for it to finish and retry.")}}}
                    Button{loading:busy(),disabled:!errors.read().is_empty() || tasks_blocked,onclick:move |_|save.call(()),{crate::i18n::t("Save configuration")}}Button{variant:ButtonVariant::Quiet,disabled:busy(),onclick:move |_|{draft.set(saved());errors.write().clear();acknowledged.write().clear();error.set(None);revision+=1;},{crate::i18n::t("Reset changes")}}}
            }
        }
    }}
}
