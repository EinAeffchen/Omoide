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
    let reviews = use_context::<crate::people::FaceReviewStore>();
    let searches = crate::search::use_search_store();
    let mut selected = ctx.selected_faces;
    let mut cleanup = ctx.cleanup;
    let mut original_boxes = ctx.original_boxes;
    use_drop(move || {
        cleanup.set(false);
        original_boxes.set(None);
        selected.set(Vec::new());
    });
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
        let reviews = reviews.clone();
        let searches = searches.clone();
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
                api.face_action(
                    &kind,
                    ids.clone(),
                    target,
                    (!name.is_empty()).then_some(name),
                )
                .await
            };
            match result {
                Ok(()) => {
                    action.set(String::new());
                    selected.set(vec![]);
                    if kind != "attach" {
                        reviews.faces_changed(&ids);
                    }
                    searches.invalidate_people();
                    ctx.reload();
                }
                Err(e) => error.set(Some(e.message)),
            }
            busy.set(false);
        });
    });
    let has_matches = detail
        .faces
        .iter()
        .any(|face| selected.read().contains(&face.id));
    rsx! {section{aria_label:crate::i18n::t("People in media"),
        if !config.presentation_mode && detail.media.duration.is_none() && (cleanup() || detail.faces.iter().chain(&detail.orphans).any(|f| valid_box(&f.bbox))) {
            button{r#type:"button",class:"ui-button secondary",aria_pressed:cleanup().to_string(),disabled:busy(),
                onclick:move |_|{
                    if cleanup(){selected.set(Vec::new());original_boxes.set(None);}
                    cleanup.toggle();
                },
                if cleanup(){{crate::i18n::t("Finish face cleanup")}}else{{crate::i18n::t("Start face cleanup")}}
            }
            if cleanup(){
                p{class:"ui-hint",{crate::i18n::t("Select faces on the photo or below to correct their matches.")}}
                if let Some(original)=original_boxes(){
                    label{class:"cleanup-scale",
                        input{r#type:"checkbox",checked:original,disabled:busy(),onchange:move |e|{
                            selected.set(Vec::new());
                            original_boxes.set(Some(e.checked()));
                        }}
                        {crate::i18n::t("Use original photo coordinates for older scans")}
                    }
                }
            }
        }
        if !config.presentation_mode && !selected.read().is_empty(){div{class:"library-toolbar",strong{{crate::i18n::tr("{0} selected", &[("0", format!("{:}", selected.read().len()))])}}
            if has_matches{Button{variant:ButtonVariant::Secondary,disabled:busy(),onclick:move |_|{person.set(None);error.set(None);action.set("detach".into());},{crate::i18n::t("Detach Faces")}}}
            for (kind,label) in [("assign",{crate::i18n::t("Assign")}),("create_person",{crate::i18n::t("Create New Person")}),("delete",{crate::i18n::t("Delete Faces")})]{Button{variant:if kind=="delete"{ButtonVariant::Danger}else{ButtonVariant::Secondary},disabled:busy(),onclick:move |_|{person.set(None);query.set(String::new());name.set(String::new());error.set(None);action.set(kind.into());},"{label}"}}
            Button{variant:ButtonVariant::Quiet,onclick:move |_|selected.set(vec![]),{crate::i18n::t("Clear faces")}}
        }}
        h3{{crate::i18n::t("Detected Persons")}}
        if detail.persons.is_empty(){p{{crate::i18n::t("No persons linked to this media.")}}}
        for p in detail.persons {
            {
                let label=p.name.filter(|n|!n.trim().is_empty()).unwrap_or_else(||crate::i18n::tr("Person {0}", &[("0",p.id.to_string())]));
                let mut matches=detail.faces.iter().filter(|f|f.person_id==Some(p.id)).collect::<Vec<_>>();
                matches.sort_by(|a,b|a.timestamp.partial_cmp(&b.timestamp).unwrap_or(std::cmp::Ordering::Equal));
                rsx!{
                    section{key:"{p.id}",class:"person-matches",aria_label:label.clone(),
                        Link{class:"detected-person",to:Route::PersonDetail{id:p.id.to_string()},
                            if let Some(face)=p.profile_face{img{src:crate::interop::thumbnail_url(&face.thumbnail_path),alt:""}}
                            strong{"{label}"}
                            span{{crate::i18n::tr("{0} media", &[("0", p.appearance_count.unwrap_or(0).to_string())])}}
                        }
                        if matches.is_empty(){p{class:"ui-hint",{crate::i18n::t("Manually linked without a face")}}}
                        else {
                            p{class:"ui-hint",{crate::i18n::t("Matched faces in this media")}}
                            div{class:"detected-faces",for face in matches {
                                FaceCrop{key:"{face.id}",face:face.clone(),matched:Some(label.clone()),selected,busy:busy()}
                            }}
                        }
                    }
                }
            }
        }
        if !config.presentation_mode{Button{variant:ButtonVariant::Secondary,onclick:move |_|{person.set(None);query.set(String::new());error.set(None);action.set("attach".into());},{crate::i18n::t("Attach Media to Person")}}}
        h3{{crate::i18n::t("Unassigned Faces")}}
        if detail.orphans.is_empty(){p{{crate::i18n::t("No unassigned faces.")}}}
        div{class:"detected-faces",for face in detail.orphans {
            FaceCrop{key:"{face.id}",face,selected,busy:busy()}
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

#[component]
fn FaceCrop(
    face: omoide_types::Face,
    #[props(default)] matched: Option<String>,
    mut selected: Signal<Vec<i64>>,
    busy: bool,
) -> Element {
    let config = use_context::<RuntimeConfig>();
    let ctx = use_context::<DetailContext>();
    let id = face.id;
    let label = match matched {
        Some(name) => crate::i18n::tr(
            "Select face {0} matched to {1}",
            &[("0", id.to_string()), ("1", name)],
        ),
        None => crate::i18n::tr("Select face {0}", &[("0", id.to_string())]),
    };
    let checked = selected.read().contains(&id);
    rsx! {div{class:"detected-face","data-face-id":"{id}",
        label{class:if checked{"face-crop checked"}else{"face-crop"},
            if let Some(path)=face.thumbnail_path.filter(|p|!p.is_empty()){
                img{src:crate::interop::thumbnail_url(&path),loading:"lazy",alt:crate::i18n::tr("Face {0}", &[("0", id.to_string())])}
            }else{span{{crate::i18n::tr("Face {0}", &[("0", id.to_string())])}}}
            if !config.presentation_mode{
                input{r#type:"checkbox",aria_label:label,checked,disabled:busy,onchange:move |_|crate::people::toggle(&mut selected,id)}
            }
        }
        if let Some(t)=face.timestamp{
            button{r#type:"button",class:"face-appearance",aria_label:crate::i18n::tr("Jump to face at {0}", &[("0",time_label(t))]),onclick:move |_|ctx.seek_to(t),"{time_label(t)}"}
        }
    }}
}

fn valid_box(bbox: &[i64]) -> bool {
    matches!(bbox, [_, _, w, h] if *w > 0 && *h > 0)
}

/// Face detection stores [x, y, width, height] in the EXIF-oriented
/// processing frame. Mirror omoide_media::frames::processing_size here
/// because the native decoder isn't available to the WASM client.
fn processing_size(size: (u32, u32)) -> (u32, u32) {
    let scale = (1280.0 / f64::from(size.0.max(size.1))).min(1.0);
    (
        (f64::from(size.0) * scale) as u32,
        (f64::from(size.1) * scale) as u32,
    )
}

fn face_rect(bbox: &[i64], size: (u32, u32)) -> Option<[f64; 4]> {
    let &[x, y, w, h] = bbox else { return None };
    let (width, height) = (f64::from(size.0), f64::from(size.1));
    if width < 1.0 || height < 1.0 || !valid_box(bbox) {
        return None;
    }
    let left = (x as f64).max(0.0);
    let top = (y as f64).max(0.0);
    let right = (x.saturating_add(w) as f64).min(width);
    let bottom = (y.saturating_add(h) as f64).min(height);
    (right > left && bottom > top).then_some([
        left * 100.0 / width,
        top * 100.0 / height,
        (right - left) * 100.0 / width,
        (bottom - top) * 100.0 / height,
    ])
}

fn photo_size() -> Option<(u32, u32)> {
    #[cfg(target_arch = "wasm32")]
    {
        use wasm_bindgen::JsCast;
        let image = web_sys::window()?
            .document()?
            .get_element_by_id("cleanup-image")?
            .dyn_into::<web_sys::HtmlImageElement>()
            .ok()?;
        let size = (image.natural_width(), image.natural_height());
        (size.0 > 0 && size.1 > 0).then_some(size)
    }
    #[cfg(not(target_arch = "wasm32"))]
    None
}

#[component]
pub(super) fn CleanupPhoto(detail: MediaDetail) -> Element {
    let ctx = use_context::<DetailContext>();
    let mut selected = ctx.selected_faces;
    let mut original_boxes = ctx.original_boxes;
    let mut size = use_signal(|| None::<(u32, u32)>);
    let mut failed = use_signal(|| false);
    let src = super::viewer::original(&detail.media.path);
    let boxes: Vec<_> = detail
        .faces
        .iter()
        .chain(&detail.orphans)
        .map(|f| f.bbox.clone())
        .collect();
    let dimensions = size().map(|full| {
        if original_boxes() == Some(true) {
            full
        } else {
            processing_size(full)
        }
    });
    let style = size()
        .map(|(w, h)| {
            format!(
                "width:min(100cqw,{}cqh)",
                100.0 * f64::from(w) / f64::from(h)
            )
        })
        .unwrap_or_default();
    rsx! {
        div{class:"cleanup-stage",
            if failed(){p{role:"alert",{crate::i18n::t("The original image could not be loaded.")}}}
            else {
                div{class:"cleanup-photo",style,
                    img{id:"cleanup-image",src,alt:detail.media.filename,draggable:false,
                        onload:move |_|{
                            if let Some(full)=photo_size(){
                                let frame = processing_size(full);
                                if frame != full {
                                    // Older scans have no flag. A box wholly outside the
                                    // processing frame is evidence for original pixels.
                                    let old=boxes.iter().any(|b| face_rect(b,frame).is_none() && face_rect(b,full).is_some());
                                    original_boxes.set(Some(old));
                                }
                                size.set(Some(full));
                            }
                        },onerror:move |_|failed.set(true)}
                    if let Some(dimensions)=dimensions{
                        for face in detail.faces.iter().chain(&detail.orphans){
                            if let Some([x,y,w,h])=face_rect(&face.bbox,dimensions){
                                {
                                    let id = face.id;
                                    let name = match face.person_id {
                                        Some(pid) => detail.persons.iter().find(|p|p.id==pid)
                                            .and_then(|p|p.name.clone()).filter(|n|!n.trim().is_empty())
                                            .unwrap_or_else(||crate::i18n::tr("Person {0}", &[("0",pid.to_string())])),
                                        None => crate::i18n::t("Unassigned"),
                                    };
                                    rsx!{
                                        button{key:"{id}",r#type:"button",class:"cleanup-face",
                                            style:"left:{x}%;top:{y}%;width:{w}%;height:{h}%",
                                            "data-face-id":"{id}","data-unassigned":face.person_id.is_none().to_string(),
                                            aria_pressed:selected.read().contains(&id).to_string(),
                                            aria_label:crate::i18n::tr("Face {0} · {1}", &[("0",id.to_string()),("1",name.clone())]),
                                            title:name.clone(),onclick:move |_|crate::people::toggle(&mut selected,id),
                                            span{class:if y<8.0{"below"}else{""},style:if x+w/2.0>50.0{"right:0"}else{"left:0"},"{name}"}
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{face_rect, processing_size};
    #[test]
    fn face_boxes_follow_processing_dimensions_and_clip_at_edges() {
        assert_eq!(
            face_rect(&[320, 240, 640, 480], processing_size((4000, 3000))),
            Some([25., 25., 50., 50.])
        );
        assert_eq!(
            face_rect(&[240, 320, 480, 640], processing_size((3000, 4000))),
            Some([25., 25., 50., 50.])
        );
        assert_eq!(
            face_rect(&[-20, 90, 70, 20], (200, 100)),
            Some([0., 90., 25., 10.])
        );
        assert_eq!(
            face_rect(&[2000, 1500, 1000, 750], (4000, 3000)),
            Some([50., 50., 25., 25.])
        );
        assert_eq!(face_rect(&[0, 0, 5, 6], (0, 0)), None);
        for bbox in [&[][..], &[1, 2, 3], &[10, 10, -1, 20], &[200, 100, 1, 1]] {
            assert_eq!(face_rect(bbox, (200, 100)), None);
        }
    }
}
