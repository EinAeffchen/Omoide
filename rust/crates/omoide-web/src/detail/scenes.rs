use super::{
    DetailContext,
    model::{scene_range, time_label},
};
use crate::{
    api::{ApiClient, RequestAbort},
    config::RuntimeConfig,
    ui::{Button, ButtonVariant, Choice, Dialog, Select, TextField},
};
use dioxus::prelude::*;
use omoide_types::{PersonRead, SceneCreate};

#[component]
pub fn SceneManager(duration: f64, persons: Vec<PersonRead>) -> Element {
    let ctx = use_context::<DetailContext>();
    let api = use_context::<ApiClient>();
    let config = use_context::<RuntimeConfig>();
    let mut scenes = use_resource(move || {
        let _ = (ctx.revision)();
        async move {
            let abort = RequestAbort::new();
            api.media_scenes(ctx.id, abort.signal()).await
        }
    });
    let mut filter = use_signal(String::new);
    let mut open = use_signal(|| false);
    let mut start = use_signal(String::new);
    let mut end = use_signal(String::new);
    let mut description = use_signal(String::new);
    let mut error = use_signal(|| None::<String>);
    let mut busy = use_signal(|| false);
    let all = scenes().and_then(Result::ok).unwrap_or_default();
    let filtered = all
        .iter()
        .filter(|s| filter().is_empty() || s.persons.iter().any(|p| p.id.to_string() == filter()))
        .cloned()
        .collect::<Vec<_>>();
    let choices = std::iter::once(Choice::new("", crate::i18n::text("All scenes")))
        .chain(persons.iter().map(|p| {
            Choice::new(
                p.id.to_string(),
                p.name.clone().unwrap_or_else(|| crate::i18n::tr("Person {0}", &[("0", format!("{:}", p.id))])),
            )
        }))
        .collect();
    let create = use_callback(move |_| {
        if *busy.peek() || config.presentation_mode {
            return;
        }
        let (from, to) = match scene_range(&start(), &end(), duration) {
            Ok(range) => range,
            Err(e) => {
                error.set(Some(crate::i18n::t(&e)));
                return;
            }
        };
        busy.set(true);
        error.set(None);
        let text = description().trim().to_owned();
        spawn(async move {
            match api
                .create_scene(
                    ctx.id,
                    SceneCreate {
                        start_time: from,
                        end_time: to,
                        description: (!text.is_empty()).then_some(text),
                    },
                )
                .await
            {
                Ok(_) => {
                    open.set(false);
                    scenes.restart();
                }
                Err(e) => error.set(Some(e.message)),
            }
            busy.set(false);
        });
    });
    let delete = use_callback(move |scene: i64| {
        if *busy.peek() || config.presentation_mode {
            return;
        }
        busy.set(true);
        error.set(None);
        spawn(async move {
            match api.delete_scene(ctx.id, scene).await {
                Ok(()) => scenes.restart(),
                Err(e) => error.set(Some(e.message)),
            }
            busy.set(false);
        });
    });
    rsx! {section{aria_label:crate::i18n::t("Scene manager"),
        div{class:"library-toolbar",Select{id:"scene-person",label:crate::i18n::t("Filter scenes by person"),value:filter(),options:choices,onchange:move |v|filter.set(v)}
            if !config.presentation_mode{Button{onclick:move |_|{start.set(time_label((ctx.position)()));end.set(String::new());description.set(String::new());error.set(None);open.set(true);},{crate::i18n::t("Add Scene")}}}
        }
        if let Some(e)=error(){if !open(){p{role:"alert","{e}"}}}
        if scenes.pending(){p{role:"status",{crate::i18n::t("Loading scenes…")}}}
        if let Some(Err(e))=scenes(){p{role:"alert","{e}"}Button{onclick:move |_|scenes.restart(),{crate::i18n::t("Retry scenes")}}}
        if !scenes.pending() && filtered.is_empty(){p{if filter().is_empty(){{crate::i18n::t("No scenes detected. Extract scenes with processing or add one manually.")}}else{{crate::i18n::t("No scenes found for this person.")}}}}
        if duration>0.0 && !all.is_empty(){div{class:"scene-timeline",aria_label:crate::i18n::t("Scene timeline"),for (scene,left,width) in all.into_iter().map(|scene|{let left=(scene.start_time/duration*100.0).clamp(0.0,100.0);let width=((scene.end_time-scene.start_time)/duration*100.0).clamp(0.5,100.0);(scene,left,width)}){button{r#type:"button",class:if filtered.iter().any(|s|s.id==scene.id){"scene-segment"}else{"scene-segment dimmed"},style:"left:{left}%;width:{width}%;",aria_label:crate::i18n::tr("Jump to scene at {0}", &[("0", time_label(scene.start_time).to_string())]),onclick:move |_|ctx.seek_to(scene.start_time)}}}}
        div{class:"scene-grid",for scene in filtered{article{class:"scene-card",key:"{scene.id}",
            button{r#type:"button",class:"scene-seek",aria_label:crate::i18n::tr("Play scene at {0}", &[("0", time_label(scene.start_time).to_string())]),onclick:move |_|ctx.seek_to(scene.start_time),
                if let Some(path)=scene.thumbnail_path{img{src:crate::interop::thumbnail_url(&path),alt:crate::i18n::tr("Scene at {0}", &[("0", time_label(scene.start_time).to_string())]),loading:"lazy"}}else{span{{crate::i18n::t("No thumbnail")}}}
            }
            strong{"{time_label(scene.start_time)} – {time_label(scene.end_time)}"}
            if let Some(text)=scene.description{p{"{text}"}}
            for person in scene.persons{span{class:"ui-chip",{person.name.unwrap_or_else(||crate::i18n::tr("Person {0}", &[("0", format!("{:}", person.id))]))}}}
            if !config.presentation_mode{Button{variant:ButtonVariant::Danger,disabled:busy(),onclick:move |_|delete.call(scene.id),{crate::i18n::t("Delete scene")}}}
        }}}
        Dialog{open:open(),title:crate::i18n::t("Add Scene"),busy:busy(),onclose:move |_|open.set(false),
            if let Some(e)=error(){p{role:"alert","{e}"}}
            form{onsubmit:move |e|{e.prevent_default();create.call(());},
                TextField{id:"scene-start",label:crate::i18n::t("Start time"),value:start(),disabled:busy(),oninput:move |v|start.set(v),hint:crate::i18n::t("M:SS or total seconds")}
                TextField{id:"scene-end",label:crate::i18n::t("End time (optional)"),value:end(),disabled:busy(),oninput:move |v|end.set(v),hint:crate::i18n::tr("Blank uses the next scene or end of video ({0})", &[("0", time_label(duration).to_string())])}
                TextField{id:"scene-description",label:crate::i18n::t("Description (optional)"),value:description(),disabled:busy(),oninput:move |v|description.set(v)}
                div{class:"ui-dialog-actions",Button{disabled:busy(),variant:ButtonVariant::Quiet,onclick:move |_|open.set(false),{crate::i18n::t("Cancel")}}Button{kind:"submit",loading:busy(),disabled:start.read().trim().is_empty(),{crate::i18n::t("Add Scene")}}}
            }
        }
    }}
}
