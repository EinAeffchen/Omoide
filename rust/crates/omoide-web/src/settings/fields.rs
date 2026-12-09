use super::model::{FieldDef, parse_input, set_value};
use crate::ui::{Choice, Select, Switch, TextField};
use dioxus::prelude::*;
use serde_json::Value;
use std::collections::HashMap;

#[component]
pub fn SettingField(
    field: FieldDef,
    mut draft: Signal<Value>,
    mut errors: Signal<HashMap<String, String>>,
) -> Element {
    let current = &draft.read()[&field.section][&field.key];
    let initial = if field.kind == "list" {
        current
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(", ")
    } else if current.is_null() {
        String::new()
    } else {
        current
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| current.to_string())
    };
    let mut raw = use_signal(|| initial);
    let id = format!("config-{}-{}", field.section, field.key);
    let error = errors.read().get(&id).cloned();
    let disabled = (field.section == "processors"
        && field.key == "face_processor_active"
        && draft.read()["general"]["enable_people"] != true)
        || (field.section == "tagging"
            && field.key == "auto_tagging"
            && draft.read()["processors"]["image_embedding_processor_active"] != true);
    let section = field.section.clone();
    let name = field.key.clone();
    let text_id = id.clone();
    let input_field = field.clone();
    rsx! {div{class:"setting-field",
        if field.kind=="bool"{Switch{label:field.label.clone(),checked:current.as_bool().unwrap_or_default(),disabled,onchange:move |value|set_value(&mut draft.write(),&section,&name,Value::Bool(value))}}
        else if field.kind=="select"{Select{id:id.clone(),label:field.label.clone(),value:current.as_str().unwrap_or_default(),options:field.options.iter().map(|v|Choice::new(&v.value,&v.label)).collect(),onchange:move |value:String|set_value(&mut draft.write(),&section,&name,Value::String(value))}}
        else if field.kind=="readonly"{TextField{id:id.clone(),label:field.label.clone(),value:format!("{} ({}-d)",current.as_str().unwrap_or_default(),draft.read()["ai"]["clip_model_embedding_size"]),readonly:true,oninput:move |_|{}}}
        else{TextField{id:id.clone(),label:field.label.clone(),value:raw(),error:error.clone(),oninput:move |text:String|{raw.set(text.clone());match parse_input(&input_field,&text){Ok(value)=>{errors.write().remove(&text_id);set_value(&mut draft.write(),&section,&name,value);},Err(e)=>{errors.write().insert(text_id.clone(),e);}}}}}
        if !field.help.is_empty(){p{class:"setting-help","{field.help}"}}
        if disabled{p{class:"setting-help","Enable the required feature or processor first."}}
    }}
}
