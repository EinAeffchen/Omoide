//! Shared acknowledged mutations: native modal, frozen body, guarded retry.
use crate::{
    api::{ApiClient, Method},
    ui::{Button, ButtonVariant, Dialog},
};
use dioxus::prelude::*;
use serde_json::Value;
#[component]
pub fn ActionDialog(
    open: bool,
    title: String,
    path: String,
    method: Method,
    onclose: EventHandler<()>,
    ondone: EventHandler<Value>,
    children: Element,
    #[props(default)] body: Option<Value>,
    #[props(default = true)] valid: bool,
    #[props(default=crate::i18n::text("Confirm").into())] confirm_label: String,
    #[props(default)] destructive: bool,
) -> Element {
    let api = use_context::<ApiClient>();
    let config = use_context::<crate::config::RuntimeConfig>();
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    use_effect(use_reactive((&open,), move |(_,)| error.set(None)));
    rsx! {Dialog{open,title,busy:busy(),onclose,
        fieldset{disabled:busy(),class:"action-fields",{children}}
        if let Some(e)=error(){p{role:"alert","{e}"}}
        div{class:"ui-dialog-actions",Button{variant:ButtonVariant::Quiet,disabled:busy(),onclick:move |_|onclose.call(()),{crate::i18n::t("Cancel")}}Button{loading:busy(),disabled:!valid || config.presentation_mode,variant:if destructive{ButtonVariant::Danger}else{ButtonVariant::Primary},onclick:move |_|{
            if *busy.peek() || !valid || config.presentation_mode{return;}busy.set(true);error.set(None);let path=path.clone();let body=body.clone();spawn(async move{let result=api.action(method,&path,body).await;busy.set(false);match result{Ok(value)=>{ondone.call(value);onclose.call(());},Err(e)=>error.set(Some(e.message))}});
        },{crate::i18n::t(&confirm_label)}}}
    }}
}
