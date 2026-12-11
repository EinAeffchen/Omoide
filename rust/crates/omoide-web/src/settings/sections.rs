use super::{
    fields::SettingField,
    model::{self, FieldDef},
};
use crate::{
    api::{ApiClient, Method, Query, RequestAbort, tasks::Processor},
    ui::{
        Button, ButtonVariant, Choice, Dialog, DirectoryPickerButton, LinearProgress, Select,
        Switch, Tabs, TextField,
    },
};
use dioxus::prelude::*;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

#[component]
pub fn MediaDirectories(
    mut draft: Signal<Value>,
    mut acknowledged: Signal<HashSet<String>>,
) -> Element {
    let dirs = draft.read()["general"]["media_dirs"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let mut remove = use_signal(|| None::<usize>);
    let mut accepted = use_signal(|| false);
    rsx! {section{aria_label:"Media directories",h2{"Media Directories"}p{"Enter absolute paths to media folders, or browse in the desktop app."}
            DirectoryPickerButton{onselect:move |path|{if let Some(dirs)=draft.write()["general"]["media_dirs"].as_array_mut(){dirs.push(json!({"path":path,"read_only":false}));}}}
            for (index,dir) in dirs.iter().enumerate(){div{class:"media-directory",key:"{index}",TextField{id:format!("media-directory-{index}"),label:format!("Media directory #{}",index+1),value:dir["path"].as_str().unwrap_or_default(),oninput:move |value|draft.write()["general"]["media_dirs"][index]["path"]=json!(value)}Switch{label:format!("Read only directory #{}",index+1),checked:dir["read_only"]==true,onchange:move |value|draft.write()["general"]["media_dirs"][index]["read_only"]=json!(value)}Button{variant:ButtonVariant::Quiet,onclick:move |_|{accepted.set(false);remove.set(Some(index));},"Remove directory #{index+1}"}}}
            Button{variant:ButtonVariant::Secondary,onclick:move |_|{if let Some(dirs)=draft.write()["general"]["media_dirs"].as_array_mut(){dirs.push(json!({"path":"","read_only":false}));}},"Add directory"}
            Dialog{open:remove().is_some(),title:"Remove media directory?",onclose:move |_|remove.set(None),p{"Indexed media for this directory will be removed when you save. The original files are kept."}p{{remove().and_then(|i|dirs.get(i)).and_then(|v|v["path"].as_str()).unwrap_or_default().to_owned()}}
                label{input{r#type:"checkbox",checked:accepted(),onchange:move |e|accepted.set(e.checked())}"I understand the indexed media for this directory will be removed when I save."}
                div{class:"ui-dialog-actions",Button{variant:ButtonVariant::Quiet,onclick:move |_|remove.set(None),"Cancel"}Button{variant:ButtonVariant::Danger,disabled:!accepted(),onclick:move |_|{if !accepted(){return;}
    if let Some(index)=remove(){let mut cfg=draft.write();if let Some(dirs)=cfg["general"]["media_dirs"].as_array_mut() && index<dirs.len(){if let Some(path)=dirs[index]["path"].as_str(){acknowledged.write().insert(model::normal_path(path));}dirs.remove(index);}}remove.set(None);},"Remove Directory"}}
            }
        }}
}
#[component]
pub fn Widgets(mut draft: Signal<Value>) -> Element {
    let saved = serde_json::from_value::<Vec<omoide_types::HomeWidgetSetting>>(
        draft.read()["general"]["home_widgets"].clone(),
    )
    .unwrap_or_default();
    let widgets = crate::library::model_widgets(&saved);
    rsx! {section{aria_label:"Homepage widgets",h2{"Homepage Widgets"}p{"Choose what shows on your homepage and its order. Save to apply."}for (index,widget) in widgets.iter().enumerate(){div{class:"widget-setting",key:"{widget.id}",Switch{label:widget_label(&widget.id),checked:widget.enabled,onchange:{let widgets=widgets.clone();move |enabled|{let mut next=widgets.clone();next[index].enabled=enabled;draft.write()["general"]["home_widgets"]=json!(next);}}}Button{variant:ButtonVariant::Quiet,disabled:index==0,onclick:{let widgets=widgets.clone();move |_|{let mut next=widgets.clone();next.swap(index,index-1);draft.write()["general"]["home_widgets"]=json!(next);}},"Move {widget_label(&widget.id)} up"}Button{variant:ButtonVariant::Quiet,disabled:index+1==widgets.len(),onclick:{let widgets=widgets.clone();move |_|{let mut next=widgets.clone();next.swap(index,index+1);draft.write()["general"]["home_widgets"]=json!(next);}},"Move {widget_label(&widget.id)} down"}}}}}
}
fn widget_label(id: &str) -> &str {
    match id {
        "on_this_day" => "On this day",
        "recent_media" => "Recent media",
        "favorites_strip" => "Favorites",
        "highlights_strip" => "Highlights",
        "albums_preview" => "Albums",
        _ => "Statistics",
    }
}
#[component]
pub fn FaceSettings(
    mut draft: Signal<Value>,
    mut errors: Signal<HashMap<String, String>>,
    definitions: Vec<FieldDef>,
    mut mode: Signal<String>,
    revision: u64,
) -> Element {
    let mut generation = use_signal(|| 0_u64);
    let preset = draft.read()["face_recognition"]["preset"]
        .as_str()
        .unwrap_or("normal")
        .to_owned();
    let detector = definitions
        .iter()
        .find(|f| f.key == "face_detection_model")
        .cloned();
    rsx! {if let Some(field)=detector{SettingField{field,draft,errors}}
        Tabs{id:"face-configuration",label:"Face recognition configuration mode",selected:mode(),options:vec![Choice::new("presets","Presets"),Choice::new("manual","Manual")],onchange:move |v|mode.set(v)}
        if mode()=="presets"{div{class:"library-toolbar",for name in ["strict","normal","loose"]{Button{variant:if preset==name{ButtonVariant::Primary}else{ButtonVariant::Secondary},onclick:move |_|{let presets=model::presets();if let Some(values)=presets[name].as_object(){let mut cfg=draft.write();for (key,value) in values{cfg["face_recognition"][key]=value.clone();}cfg["face_recognition"]["preset"]=json!(name);}errors.write().retain(|key,_|!key.starts_with("config-face_recognition-"));generation+=1;},"{name}"}}}p{match preset.as_str(){"strict"=>"Highest precision, with stronger matches before grouping.","loose"=>"Includes more borderline matches and needs more review.","normal"=>"Balanced defaults for most libraries.",_=>"Custom values are active. Choose Manual to review them or select a preset."}}}
        else{p{"Changing a manual field switches the preset to Custom."}div{class:"settings-fields",for field in definitions.iter().filter(|f|f.key!="face_detection_model" && model::show_field(f,&draft.read(),"manual")){SettingField{key:"{field.key}-{revision}-{generation()}",field:field.clone(),draft,errors}}}}
    }
}
#[component]
pub fn Processors(
    draft: Signal<Value>,
    errors: Signal<HashMap<String, String>>,
    definitions: Vec<FieldDef>,
) -> Element {
    let api = use_context::<ApiClient>();
    let events = crate::tasks::use_task_events(true);
    let mut running = use_signal(|| None::<String>);
    let mut message = use_signal(|| None::<String>);
    let mut failure = use_signal(|| None::<String>);
    let launch = use_callback(move |(processor, force): (Processor, bool)| {
        if running.peek().is_some() {
            return;
        }
        running.set(Some(processor.key().into()));
        failure.set(None);
        spawn(async move {
            let result = api.run_processor(processor, force).await;
            match result {
                Ok(_) => {
                    message.set(Some(format!(
                        "Started {}{}.",
                        processor.label(),
                        if force { " (reprocessing all)" } else { "" }
                    )));
                    events.refresh();
                }
                Err(e) => failure.set(Some(e.message)),
            }
            running.set(None);
        });
    });
    rsx! {if let Some(error)=failure(){p{role:"alert","{error}"}}if let Some(message)=message(){p{role:"status","{message}"}}
        for (field,processor) in definitions.into_iter().zip([Processor::Exif,Processor::Faces,Processor::Embeddings,Processor::Tags,Processor::Blur]){section{class:"processor-setting",key:"{field.key}",SettingField{field,draft,errors}div{class:"library-toolbar",Button{variant:ButtonVariant::Secondary,disabled:running().is_some(),onclick:move |_|launch.call((processor,false)),"Run {processor.label()}"}Button{variant:ButtonVariant::Secondary,disabled:running().is_some(),onclick:move |_|launch.call((processor,true)),"Rerun All {processor.label()}"}}}}
    }
}
#[component]
pub fn VideoOptions(mut draft: Signal<Value>) -> Element {
    let api = use_context::<ApiClient>();
    let events = crate::tasks::use_task_events(true);
    let mut pending = use_signal(|| None::<String>);
    let mut acknowledged = use_signal(|| false);
    let mut busy = use_signal(|| false);
    let mut message = use_signal(|| None::<String>);
    let mut error = use_signal(|| None::<String>);
    let mode = draft.read()["video"]["auto_convert"]
        .as_str()
        .unwrap_or("off")
        .to_owned();
    let replacement = pending().as_deref() == Some("replace_original");
    rsx! {section{h2{"Automatic Conversion of Unplayable Videos"}Select{id:"automatic-video-conversion",label:"Conversion mode",value:mode.clone(),options:vec![Choice::new("off","Off"),Choice::new("keep_original","Convert and keep originals"),Choice::new("replace_original","Convert and replace originals")],onchange:move |value:String|{if value=="off"{draft.write()["video"]["auto_convert"]=json!(value);}else{acknowledged.set(false);pending.set(Some(value));}}}
            if mode!="off"{p{if mode=="replace_original"{"Original video files are deleted after successful conversion. Read-only directories are skipped."}else{"Playable MP4 copies use extra disk space. Original files are kept."}}}
            Button{variant:ButtonVariant::Secondary,disabled:busy() || mode=="off",loading:busy(),onclick:move |_|{if *busy.peek(){return;}busy.set(true);error.set(None);spawn(async move{let result=api.action(Method::Post,"/api/tasks/convert_videos",None).await;busy.set(false);match result{Ok(_)=>{message.set(Some("Conversion started; progress is shown under Tasks.".into()));events.refresh();},Err(e)=>error.set(Some(e.message))}});},"Convert unplayable videos now"}p{class:"setting-help","Uses the saved conversion mode. Save your changes first."}
            if let Some(error)=error(){p{role:"alert","{error}"}}if let Some(message)=message(){p{role:"status","{message}"}}
            Dialog{open:pending().is_some(),title:if replacement{"Replace original videos?"}else{"Keep converted copies?"},onclose:move |_|pending.set(None),p{if replacement{"After each scan, unplayable videos are converted to MP4 and their original files are permanently deleted. Original format and quality cannot be restored. Read-only directories are skipped."}else{"After each scan, unplayable videos are converted into MP4 copies in the data directory. Original files are kept. Copies use extra disk space, and conversion uses CPU or GPU time."}}
                if replacement{label{input{r#type:"checkbox",checked:acknowledged(),onchange:move |e|acknowledged.set(e.checked())}"I understand that the original video files will be permanently deleted."}}
                div{class:"ui-dialog-actions",Button{variant:ButtonVariant::Quiet,onclick:move |_|pending.set(None),"Cancel"}Button{variant:if replacement{ButtonVariant::Danger}else{ButtonVariant::Primary},disabled:replacement && !acknowledged(),onclick:move |_|{if replacement && !acknowledged(){return;}
    if let Some(mode)=pending(){draft.write()["video"]["auto_convert"]=json!(mode);}pending.set(None);},if replacement{"Replace originals"}else{"Keep copies"}}}
            }
        }}
}
#[component]
pub fn RamStatus(enabled: bool) -> Element {
    let api = use_context::<ApiClient>();
    let mut status = use_signal(|| None::<omoide_types::RamModelStatus>);
    let mut error = use_signal(|| None::<String>);
    use_resource(use_reactive((&enabled,), move |(enabled,)| async move {
        if !enabled {
            return;
        }
        loop {
            let abort = RequestAbort::new();
            match api
                .get::<omoide_types::RamModelStatus>(
                    "/api/config/ram-model",
                    Query::default(),
                    abort.signal(),
                )
                .await
            {
                Ok(value) => {
                    let terminal = ["ready", "error", "disabled"].contains(&value.status.as_str());
                    status.set(Some(value));
                    error.set(None);
                    if terminal {
                        return;
                    }
                }
                Err(e) => {
                    error.set(Some(e.message));
                    return;
                }
            }
            #[cfg(target_arch = "wasm32")]
            gloo_timers::future::TimeoutFuture::new(1000).await;
            #[cfg(not(target_arch = "wasm32"))]
            std::future::pending::<()>().await;
        }
    }));
    rsx! {if enabled{if let Some(error)=error(){p{role:"alert","RAM++ status: {error}"}}if let Some(status)=status(){match status.status.as_str(){"ready"=>rsx!{p{role:"status","RAM++ model is ready."}},"error"=>rsx!{p{role:"alert","RAM++ setup failed: {status.error.as_deref().unwrap_or_default()}. Save settings again to retry."}},"downloading"=>rsx!{p{role:"status","Downloading RAM++ model files. You can continue using Omoide."}LinearProgress{label:"RAM++ model download",value:status.total_bytes.filter(|v|*v>0).map(|total|status.downloaded_bytes.unwrap_or_default() as f64/total as f64*100.)}},_=>rsx!{p{"Save settings to prepare RAM++ automatically."}}}}}}
}
