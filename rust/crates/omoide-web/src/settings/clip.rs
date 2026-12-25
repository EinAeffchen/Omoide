use crate::api::{ApiClient, Method, Query};
use crate::data::use_read;
use crate::i18n::{t, tr};
use crate::tasks::{TaskFailures, use_task_events};
use crate::ui::{Button, ButtonVariant, Choice, Select, TextField};
use dioxus::prelude::*;
use omoide_types::{AiSettings, ClipModel};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;

#[component]
pub(super) fn SearchOverride(
    model: ClipModel,
    mut draft: Signal<Value>,
    mut errors: Signal<HashMap<String, String>>,
) -> Element {
    let mut raw = use_signal(|| {
        let ai: AiSettings =
            serde_json::from_value(draft.peek()["ai"].clone()).expect("validated AI configuration");
        ai.search_override(model)
            .map(|v| v.to_string())
            .unwrap_or_default()
    });
    let id = format!("config-ai-search-{model}");
    let error = errors.read().get(&id).cloned();
    rsx! {
        TextField {
            id: id.clone(), label: model.to_string(), value: raw(),
            placeholder: format!("{:.2}", model.search_default()), error,
            oninput: move |text: String| {
                raw.set(text.clone());
                let value = if text.trim().is_empty() {
                    None
                } else if let Ok(v) = text.trim().parse::<f64>() && (0.0..=2.0).contains(&v) {
                    Some(v)
                } else {
                    errors.write().insert(id.clone(), crate::i18n::t("Enter a number from 0 to 2."));
                    return;
                };
                errors.write().remove(&id);
                let mut ai: AiSettings = serde_json::from_value(draft.peek()["ai"].clone())
                    .expect("validated AI configuration");
                ai.set_search_override(model, value);
                draft.write()["ai"] = json!(ai);
            }
        }
    }
}

#[derive(Clone, Deserialize)]
struct Catalog {
    profile: String,
    active: Option<String>,
    pending: Option<Pending>,
    legacy: Option<Legacy>,
    models: Vec<Model>,
    deployment_override: Option<String>,
    freed_pages: Option<i64>,
}

#[derive(Clone, Deserialize)]
struct Pending {
    id: String,
    model: String,
    status: String,
}

#[derive(Clone, Deserialize)]
struct Legacy {
    media_count: i64,
    scene_count: i64,
    media_dimension: Option<i64>,
    scene_dimension: Option<i64>,
    suggested: Option<Suggested>,
}

#[derive(Clone, Deserialize)]
struct Suggested {
    model: String,
    reason: String,
}

fn suggestion_reason(suggested: &Suggested, dimension: i64) -> String {
    let (model, dim) = (suggested.model.clone(), dimension.to_string());
    match suggested.reason.as_str() {
        "configured" => tr(
            "Suggested: {0}. It is the model in this profile's settings, and the old vectors have its dimension ({1}).",
            &[("0", model), ("1", dim)],
        ),
        "only_dimension" => tr(
            "Suggested: {0}. It is the only supported model with {1}-dimensional vectors.",
            &[("0", model), ("1", dim)],
        ),
        _ => tr(
            "Suggested: {0}. Several models produce {1}-dimensional vectors; {0} is the default, so it is the most likely. Pick another model if you changed it in the past.",
            &[("0", model), ("1", dim)],
        ),
    }
}

#[derive(Clone, Deserialize)]
struct Model {
    model: String,
    dimension: usize,
    cached: bool,
    retained: bool,
    coverage: Option<i64>,
    download_bytes: i64,
    vector_bytes: i64,
    can_adopt: bool,
}

fn estimate(bytes: i64) -> String {
    if bytes >= 1_000_000_000 {
        format!("{:.1} GB", bytes as f64 / 1_000_000_000.0)
    } else {
        format!("{:.1} MB", bytes as f64 / 1_000_000.0)
    }
}

#[component]
pub(super) fn ClipSettings(blocked: bool) -> Element {
    let api = use_context::<ApiClient>();
    let events = use_task_events(true);
    let snapshot = events.snapshot.read();
    let revision = snapshot.version(&["rebuild_clip_index"]);
    let active_build = snapshot
        .active
        .iter()
        .find(|item| item.task_type == "rebuild_clip_index")
        .map(|item| item.status);
    drop(snapshot);
    let mut remote = use_read::<Catalog>("/api/config/clip".into(), Query::default(), revision);
    use_effect(use_reactive((&active_build,), move |_| remote.restart()));
    let mut selected = use_signal(String::new);
    let mut confirmation = use_signal(|| None::<bool>);
    let mut free = use_signal(|| false);
    let mut busy = use_signal(|| false);
    let mut message = use_signal(|| None::<String>);
    let mut error = use_signal(|| None::<String>);
    let mut failures = use_signal(|| None::<String>);
    let Some(catalog) = remote() else {
        return rsx! {p{role:"status",{t("Loading CLIP models…")}}};
    };
    let catalog = match catalog {
        Ok(value) => value,
        Err(err) => {
            return rsx! {
                p{role:"alert","{err}"}
                Button{variant:ButtonVariant::Quiet,onclick:move |_|remote.restart(),{t("Retry CLIP status")}}
            };
        }
    };
    let choices: Vec<_> = catalog
        .models
        .iter()
        .filter(|m| {
            catalog
                .deployment_override
                .as_ref()
                .is_none_or(|name| &m.model == name)
        })
        .collect();
    let model = choices
        .iter()
        .copied()
        .find(|m| m.model == selected())
        .or_else(|| {
            let suggested = catalog.legacy.as_ref()?.suggested.as_ref()?;
            choices
                .iter()
                .copied()
                .find(|m| m.model == suggested.model && m.can_adopt)
        })
        .or_else(|| {
            choices
                .iter()
                .copied()
                .find(|m| Some(&m.model) == catalog.active.as_ref())
        })
        .or_else(|| choices.first().copied());
    let Some(model) = model else {
        return rsx! {};
    };
    let name = model.model.clone();
    let profile = catalog.profile;
    let send = move |_| {
        let Some(identify) = confirmation() else {
            return;
        };
        let body = json!({"profile": profile, "model": name, "confirmed": true,
            "identify_legacy": identify, "free_previous": free()});
        busy.set(true);
        error.set(None);
        message.set(None);
        spawn(async move {
            match api
                .action(Method::Post, "/api/config/clip", Some(body))
                .await
            {
                Ok(result) => {
                    confirmation.set(None);
                    message.set(Some(if result.get("task_id").is_some() {
                        t("CLIP build queued. Follow its progress in Tasks.")
                    } else {
                        t("CLIP index selected.")
                    }));
                    remote.restart();
                    events.refresh();
                }
                Err(err) => error.set(Some(err.message)),
            }
            busy.set(false);
        });
    };
    let has_prior_vectors = catalog.active.is_some() || catalog.legacy.is_some();
    let paused = catalog
        .pending
        .as_ref()
        .is_some_and(|job| job.status == "paused");
    let can_switch =
        !blocked && !busy() && !paused && Some(&model.model) != catalog.active.as_ref();
    rsx! {
        section{class:"settings-fields",aria_label:t("CLIP model"),
            h2{{t("CLIP model")}}
            if let Some(active)=catalog.active.as_deref() {
                p{{tr("Active model: {0}", &[("0",active.to_owned())])}}
            }
            if let Some(legacy)=catalog.legacy.as_ref() {
                p{role:"status",{tr("Found {0} media vectors and {1} scene vectors without a recorded model. Semantic search, auto-tagging and new embeddings stay paused until the model is confirmed.", &[("0",legacy.media_count.to_string()),("1",legacy.scene_count.to_string())])}}
                p{class:"setting-help",{t("Why: Omoide now keeps a separate search index for each CLIP model, so you can switch models without mixing incompatible vectors. Libraries created before this change stored vectors without the model's name. The vectors are still there; Omoide only needs to know which model created them.")}}
                if let (Some(suggested), Some(dimension)) = (legacy.suggested.as_ref(), legacy.media_dimension.or(legacy.scene_dimension)) {
                    p{class:"setting-help",{suggestion_reason(suggested, dimension)}}
                } else {
                    p{class:"setting-help",{t("No supported model matches the dimension of the old vectors. Build a new index to enable semantic search.")}}
                }
            }
            if let Some(name)=catalog.deployment_override {
                p{class:"setting-help",{tr("OMOIDE_AI__CLIP_MODEL selects {0} for this deployment. A build must finish before the model can become active.", &[("0",name)])}}
            }
            if let Some(job)=catalog.pending {
                if job.status == "failed" {
                    div{class:"task-warning",role:"alert",
                        p{{tr("CLIP build for {0} failed. Finished files are kept: fix the problems listed under {1}, then build this model again.", &[("0",job.model),("1",t("View failures"))])}}
                        Button{variant:ButtonVariant::Quiet,onclick:move |_|failures.set(Some(job.id.clone())),{t("View failures")}}
                    }
                } else {
                    p{role:"status",{tr("CLIP build for {0}: {1}. See Tasks for progress and controls.", &[("0",job.model),("1",t(&job.status))])}}
                }
            }
            if let Some(pages)=catalog.freed_pages {
                p{role:"status",{tr("SQLite freed {0} pages for reuse inside the profile database. The database file may stay the same size.", &[("0",pages.to_string())])}}
            }
            Select{id:"clip-model",label:t("Model"),value:model.model.clone(),
                options:choices.iter().map(|m|Choice::new(m.model.clone(),format!("{} ({}-d)",m.model,m.dimension))).collect(),
                onchange:move |value|{selected.set(value);confirmation.set(None);message.set(None);error.set(None);}
            }
            if model.cached {p{class:"setting-help",{t("Model weights cached")}}}
            else {p{class:"setting-help",{tr("Estimated model download: {0}", &[("0",estimate(model.download_bytes))])}}}
            p{class:"setting-help",{tr("Estimated vector storage: {0}, plus database overhead", &[("0",estimate(model.vector_bytes))])}}
            if model.retained {
                p{class:"setting-help",{tr("Retained index with {0} eligible media already embedded.", &[("0",model.coverage.unwrap_or_default().to_string())])}}
            }
            if let Some(error)=error(){p{role:"alert","{error}"}}
            if let Some(message)=message(){p{role:"status","{message}"}}
            if let Some(identify)=confirmation() {
                fieldset{disabled:busy(),
                    legend{if identify{{t("Identify legacy model")}}else{{t("Confirm CLIP index build")}}}
                    if identify {
                        p{{tr("Omoide will use the existing vectors as the {0} index. If this guess is wrong, search results will be poor; build a new index for the right model to fix it.", &[("0",model.model.clone())])}}
                    } else {
                        p{{t("Building the index can take a long time. Search keeps using the current index until the new index is ready.")}}
                        if has_prior_vectors {
                            label{input{r#type:"radio",name:"clip-storage",checked:!free(),onchange:move |_|free.set(false)}{t("Keep previous embeddings")}}
                            label{input{r#type:"radio",name:"clip-storage",checked:free(),onchange:move |_|free.set(true)}{t("Free previous embedding storage after the new index is ready")}}
                            p{class:"setting-help",{t("Downloaded model weights are kept in the model cache.")}}
                        }
                    }
                    Button{disabled:!can_switch,loading:busy(),onclick:send,if identify{{t("Confirm legacy model")}}else{{t("Start build")}}}
                    Button{variant:ButtonVariant::Quiet,onclick:move |_|confirmation.set(None),{t("Cancel")}}
                }
            } else {
                div{class:"settings-save",
                    Button{disabled:!can_switch,onclick:move |_|{free.set(false);confirmation.set(Some(false));},{t("Build or switch index")}}
                    if model.can_adopt {
                        Button{variant:ButtonVariant::Secondary,disabled:!can_switch,onclick:move |_|{free.set(false);confirmation.set(Some(true));},if catalog.legacy.as_ref().and_then(|l|l.suggested.as_ref()).is_some_and(|s|s.model==model.model) {{t("Use suggested model")}} else {{t("Identify legacy model")}}}
                    }
                }
            }
            TaskFailures{task:failures}
        }
    }
}
