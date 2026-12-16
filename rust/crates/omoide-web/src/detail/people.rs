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
            if !["attach", "assign"].contains(&action.as_str()) || query.trim().chars().count() < 2
            {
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
                                crate::i18n::text("This media is already linked to that person."),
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
    rsx! {section{aria_label:crate::i18n::t("People in media"),
        if !timed.is_empty(){h3{{crate::i18n::t("Appearances")}}div{class:"face-appearances",for face in timed{button{r#type:"button",class:"face-appearance",aria_label:crate::i18n::tr("Jump to face at {0}", &[("0", time_label(face.timestamp.unwrap_or_default()).to_string())]),onclick:move |_|ctx.seek_to(face.timestamp.unwrap_or_default()),img{src:crate::interop::thumbnail_url(&face.thumbnail_path),alt:crate::i18n::tr("Face {0}", &[("0", format!("{:}", face.id))])}span{"{time_label(face.timestamp.unwrap_or_default())}"}}}}}
        h3{{crate::i18n::t("Detected Persons")}}
        if detail.persons.is_empty(){p{{crate::i18n::t("No persons linked to this media.")}}}
        div{class:"detected-persons",for p in detail.persons{Link{class:"detected-person",to:Route::PersonDetail{id:p.id.to_string()},if let Some(face)=p.profile_face{img{src:crate::interop::thumbnail_url(&face.thumbnail_path),alt:""}}strong{{p.name.unwrap_or_else(||crate::i18n::tr("Person {0}", &[("0", format!("{:}", p.id))]))}}span{{crate::i18n::tr("{0} media", &[("0", format!("{:}", p.appearance_count.unwrap_or(0)))])}}}}}
        if !config.presentation_mode{Button{variant:ButtonVariant::Secondary,onclick:move |_|{person.set(None);query.set(String::new());error.set(None);action.set("attach".into());},{crate::i18n::t("Attach Media to Person")}}}
        h3{{crate::i18n::t("Unassigned Faces")}}
        if detail.orphans.is_empty(){p{{crate::i18n::t("No unassigned faces.")}}}
        div{class:"detected-faces",for face in detail.orphans{label{class:"detected-face",key:"{face.id}",img{src:crate::interop::thumbnail_url(face.thumbnail_path.as_deref().unwrap_or("")),alt:crate::i18n::tr("Face {0}", &[("0", format!("{:}", face.id))])}
            if !config.presentation_mode{input{r#type:"checkbox",aria_label:crate::i18n::tr("Select face {0}", &[("0", format!("{:}", face.id))]),checked:selected.read().contains(&face.id),disabled:busy(),onchange:move |_|{let mut ids=selected.write();if let Some(i)=ids.iter().position(|v|*v==face.id){ids.remove(i);}else{ids.push(face.id);}}}}
            if let Some(t)=face.timestamp{button{r#type:"button",onclick:move |_|ctx.seek_to(t),"{time_label(t)}"}}
        }}}
        if !config.presentation_mode && !selected.read().is_empty(){div{class:"library-toolbar",strong{{crate::i18n::tr("{0} selected", &[("0", format!("{:}", selected.read().len()))])}}
            for (kind,label) in [("assign",{crate::i18n::t("Assign")}),("create_person",{crate::i18n::t("Create New Person")}),("detach",{crate::i18n::t("Detach Faces")}),("delete",{crate::i18n::t("Delete Faces")})]{Button{variant:if kind=="delete"{ButtonVariant::Danger}else{ButtonVariant::Secondary},disabled:busy(),onclick:move |_|{person.set(None);query.set(String::new());name.set(String::new());error.set(None);action.set(kind.into());},"{label}"}}
            Button{variant:ButtonVariant::Quiet,onclick:move |_|selected.set(vec![]),{crate::i18n::t("Clear faces")}}
        }}
        Dialog{open:!action().is_empty(),title:match action().as_str(){"assign"=>crate::i18n::text("Assign to Person"),"attach"=>crate::i18n::text("Attach Media to Person"),"create_person"=>crate::i18n::text("Create New Person"),"delete"=>crate::i18n::text("Delete Faces"),_=>crate::i18n::text("Detach Faces")},busy:busy(),onclose:move |_|action.set(String::new()),
            if let Some(e)=error(){p{role:"alert","{e}"}}
            if action()=="assign" || action()=="attach"{TextField{id:"face-person-search",label:crate::i18n::t("Search for person"),value:query(),disabled:busy(),oninput:move |v|{person.set(None);query.set(v);},hint:crate::i18n::t("Type at least two characters")}
                if people.state()() == UseResourceState::Pending{p{role:"status",{crate::i18n::t("Searching people…")}}}
                else if let Some(Err(e))=people(){p{role:"alert","{e}"}Button{onclick:move |_|people.restart(),{crate::i18n::t("Retry people")}}}
                else if let Some(Ok(people))=people(){div{class:"person-choices",for p in people{label{input{r#type:"radio",name:"target-person",checked:person()==Some(p.id),disabled:busy(),onchange:move |_|person.set(Some(p.id))}{p.name.unwrap_or_else(||crate::i18n::tr("Person {0}", &[("0", format!("{:}", p.id))]))}}}}}
            }else if action()=="create_person"{TextField{id:"face-person-name",label:crate::i18n::t("Person name (optional)"),value:name(),disabled:busy(),oninput:move |v|name.set(v)}}else{p{if action()=="delete"{{crate::i18n::t("Delete the selected faces? This cannot be undone.")}}else{{crate::i18n::t("Detach the selected faces from their persons?")}}}}
            div{class:"ui-dialog-actions",Button{disabled:busy(),variant:ButtonVariant::Quiet,onclick:move |_|action.set(String::new()),{crate::i18n::t("Cancel")}}Button{loading:busy(),disabled:(action()=="assign" || action()=="attach") && person().is_none(),onclick:move |_|run.call(()),{crate::i18n::t("Confirm")}}}
        }
    }}
}
