use super::{DetailContext, model::time_label};
use crate::{
    api::{ApiClient, RequestAbort},
    config::RuntimeConfig,
    routes::Route,
    ui::{Button, ButtonVariant, Dialog, TextField, Tone, use_toasts},
};
use dioxus::prelude::*;
use omoide_types::MediaDetail;

#[component]
pub fn DetectedPeople(detail: MediaDetail) -> Element {
    let ctx = use_context::<DetailContext>();
    let api = use_context::<ApiClient>();
    let config = use_context::<RuntimeConfig>();
    let toast = use_toasts();
    let mut selected = use_signal(Vec::<i64>::new);
    let mut action = use_signal(String::new);
    let mut query = use_signal(String::new);
    let mut person = use_signal(|| None::<i64>);
    let mut name = use_signal(String::new);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let mut people = use_resource(move || {
        let query = query();
        let action = action();
        async move {
            if !["attach", "assign"].contains(&action.as_str()) || query.trim().len() < 2 {
                return Ok(vec![]);
            }
            let abort = RequestAbort::new();
            #[cfg(target_arch = "wasm32")]
            gloo_timers::future::TimeoutFuture::new(300).await;
            api.people_options(query.trim(), abort.signal()).await
        }
    });
    let run = use_callback(move |_| {
        if *busy.peek() || config.presentation_mode {
            return;
        }
        busy.set(true);
        error.set(None);
        let kind = action();
        let ids = selected();
        let target = person();
        let name = name().trim().to_owned();
        spawn(async move {
            let result = if kind == "attach" {
                match target {
                    Some(p) => api.attach_media(ctx.id, p).await.map(|added| {
                        if !added {
                            toast.push(
                                Tone::Neutral,
                                "This media is already linked to that person.",
                            );
                        }
                    }),
                    None => {
                        busy.set(false);
                        return;
                    }
                }
            } else {
                api.face_action(&kind, ids, target, (!name.is_empty()).then_some(name))
                    .await
            };
            match result {
                Ok(()) => {
                    action.set(String::new());
                    selected.set(vec![]);
                    ctx.reload();
                }
                Err(e) => error.set(Some(e.message)),
            }
            busy.set(false);
        });
    });
    let mut timed = detail.media.faces.clone();
    timed.retain(|f| f.timestamp.is_some());
    timed.sort_by(|a, b| {
        a.timestamp
            .partial_cmp(&b.timestamp)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    rsx! {section{aria_label:"People in media",
        if !timed.is_empty(){h3{"Appearances"}div{class:"face-appearances",for face in timed{button{r#type:"button",class:"face-appearance",aria_label:"Jump to face at {time_label(face.timestamp.unwrap_or_default())}",onclick:move |_|ctx.seek_to(face.timestamp.unwrap_or_default()),img{src:crate::interop::thumbnail_url(&face.thumbnail_path),alt:"Face {face.id}"}span{"{time_label(face.timestamp.unwrap_or_default())}"}}}}}
        h3{"Detected Persons"}
        if detail.persons.is_empty(){p{"No persons linked to this media."}}
        div{class:"detected-persons",for p in detail.persons{Link{class:"detected-person",to:Route::PersonDetail{id:p.id.to_string()},if let Some(face)=p.profile_face{img{src:crate::interop::thumbnail_url(&face.thumbnail_path),alt:""}}strong{{p.name.unwrap_or_else(||format!("Person {}",p.id))}}span{"{p.appearance_count.unwrap_or(0)} media"}}}}
        if !config.presentation_mode{Button{variant:ButtonVariant::Secondary,onclick:move |_|{person.set(None);query.set(String::new());error.set(None);action.set("attach".into());},"Attach Media to Person"}}
        h3{"Unassigned Faces"}
        if detail.orphans.is_empty(){p{"No unassigned faces."}}
        div{class:"detected-faces",for face in detail.orphans{label{class:"detected-face",key:"{face.id}",img{src:crate::interop::thumbnail_url(face.thumbnail_path.as_deref().unwrap_or("")),alt:"Face {face.id}"}
            if !config.presentation_mode{input{r#type:"checkbox",aria_label:"Select face {face.id}",checked:selected.read().contains(&face.id),disabled:busy(),onchange:move |_|{let mut ids=selected.write();if let Some(i)=ids.iter().position(|v|*v==face.id){ids.remove(i);}else{ids.push(face.id);}}}}
            if let Some(t)=face.timestamp{button{r#type:"button",onclick:move |_|ctx.seek_to(t),"{time_label(t)}"}}
        }}}
        if !config.presentation_mode && !selected.read().is_empty(){div{class:"library-toolbar",strong{"{selected.read().len()} selected"}
            for (kind,label) in [("assign","Assign"),("create_person","Create New Person"),("detach","Detach Faces"),("delete","Delete Faces")]{Button{variant:if kind=="delete"{ButtonVariant::Danger}else{ButtonVariant::Secondary},disabled:busy(),onclick:move |_|{person.set(None);query.set(String::new());name.set(String::new());error.set(None);action.set(kind.into());},"{label}"}}
            Button{variant:ButtonVariant::Quiet,onclick:move |_|selected.set(vec![]),"Clear faces"}
        }}
        Dialog{open:!action().is_empty(),title:match action().as_str(){"assign"=>"Assign to Person","attach"=>"Attach Media to Person","create_person"=>"Create New Person","delete"=>"Delete Faces",_=>"Detach Faces"},busy:busy(),onclose:move |_|action.set(String::new()),
            if let Some(e)=error(){p{role:"alert","{e}"}}
            if action()=="assign" || action()=="attach"{TextField{id:"face-person-search",label:"Search for person",value:query(),disabled:busy(),oninput:move |v|{person.set(None);query.set(v);},hint:"Type at least two characters"}
                if people.pending(){p{role:"status","Searching people…"}}
                if let Some(Err(e))=people(){p{role:"alert","{e}"}Button{onclick:move |_|people.restart(),"Retry people"}}
                if let Some(Ok(people))=people(){div{class:"person-choices",for p in people{label{input{r#type:"radio",name:"target-person",checked:person()==Some(p.id),disabled:busy(),onchange:move |_|person.set(Some(p.id))}{p.name.unwrap_or_else(||format!("Person {}",p.id))}}}}}
            }else if action()=="create_person"{TextField{id:"face-person-name",label:"Person name (optional)",value:name(),disabled:busy(),oninput:move |v|name.set(v)}}else{p{if action()=="delete"{"Delete the selected faces? This cannot be undone."}else{"Detach the selected faces from their persons?"}}}
            div{class:"ui-dialog-actions",Button{disabled:busy(),variant:ButtonVariant::Quiet,onclick:move |_|action.set(String::new()),"Cancel"}Button{loading:busy(),disabled:(action()=="assign" || action()=="attach") && person().is_none(),onclick:move |_|run.call(()),"Confirm"}}
        }
    }}
}
