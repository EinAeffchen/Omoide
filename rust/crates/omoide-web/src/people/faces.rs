use super::{tags::PersonPicker, toggle};
use crate::{
    actions::ActionDialog,
    api::{ApiClient, Method, Query, RequestAbort},
    config::RuntimeConfig,
    data::use_paged,
    interop::thumbnail_url,
    library::{MediaNavigation, preference, save_preference, use_library_store},
    routes::{Route, RouteQuery},
    ui::{Button, ButtonVariant, Choice, InfiniteList, Select, TextField},
};
use dioxus::prelude::*;
use omoide_types::FaceRead;
use serde_json::json;

#[component]
pub fn FaceManager(
    #[props(default)] person_id: Option<i64>,
    #[props(default)] suggested: bool,
    #[props(default)] revision: u64,
    #[props(default)] onchanged: EventHandler<()>,
    #[props(default)] pinned_media: Option<i64>,
) -> Element {
    let api = use_context::<ApiClient>();
    let config = use_context::<RuntimeConfig>();
    let mut sort = use_signal(|| {
        preference("personFacesSortBy")
            .filter(|v| ["id_desc", "date_desc", "date_asc"].contains(&v.as_str()))
            .unwrap_or_else(|| "id_desc".into())
    });
    let mut limit = use_signal(|| {
        preference("personSuggestedFacesLimit")
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(100)
            .clamp(10, 300)
    });
    let mut refresh = use_signal(|| 0_u64);
    let path = person_id.map_or_else(
        || "/api/faces/orphans".into(),
        |id| format!("/api/person/{id}/faces"),
    );
    let pager = use_paged::<FaceRead>(
        if suggested { String::new() } else { path },
        Query::default()
            .push("limit", 20)
            .push("sort_by", sort())
            .optional("media_id", pinned_media),
        revision + refresh(),
    );
    let suggestions = use_resource(use_reactive(
        (&suggested, &person_id, &revision),
        move |(suggested, id, revision)| {
            let limit = limit();
            let _ = refresh();
            async move {
                let _ = revision;
                if !suggested {
                    return Ok(vec![]);
                }
                let abort = RequestAbort::new();
                api.get::<Vec<FaceRead>>(
                    &format!("/api/person/{}/suggest-faces", id.unwrap_or_default()),
                    Query::default().push("limit", limit),
                    abort.signal(),
                )
                .await
            }
        },
    ));
    let state = (pager.state)();
    let faces = if suggested {
        suggestions().and_then(Result::ok).unwrap_or_default()
    } else {
        state.items.clone()
    };
    let mut selected = use_signal(Vec::<i64>::new);
    use_effect(use_reactive((&suggested,), move |(suggested,)| {
        let ids = if suggested {
            suggestions()
                .and_then(Result::ok)
                .unwrap_or_default()
                .into_iter()
                .map(|f| f.id)
                .collect::<Vec<_>>()
        } else {
            (pager.state)().items.into_iter().map(|f| f.id).collect()
        };
        selected.write().retain(|id| ids.contains(id));
    }));
    let nav = use_navigator();
    let mut frozen = use_signal(Vec::<i64>::new);
    let mut action = use_signal(String::new);
    let mut name = use_signal(String::new);
    let mut target = use_signal(|| None::<i64>);
    let mut group = use_signal(|| config.group_faces_by_video);
    let mut profile_busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let mutate_profile = use_callback(move |face: i64| {
        if profile_busy() || config.presentation_mode {
            return;
        }
        let Some(id) = person_id else {
            return;
        };
        profile_busy.set(true);
        error.set(None);
        spawn(async move {
            let result = api
                .action(
                    Method::Patch,
                    &format!("/api/person/{id}"),
                    Some(json!({"profile_face_id":face})),
                )
                .await;
            profile_busy.set(false);
            match result {
                Ok(_) => onchanged.call(()),
                Err(e) => error.set(Some(e.message)),
            }
        });
    });
    let queryids = frozen()
        .iter()
        .fold(Query::default(), |q, id| q.push("face_ids", id))
        .append_to("/api/faces/");
    let (method, path, body) = match action().as_str() {
        "delete" => (Method::Delete, queryids, None),
        "assign" => (
            Method::Post,
            "/api/faces/assign".into(),
            Some(json!({"face_ids":frozen(),"person_id":target()})),
        ),
        "create_person" => (
            Method::Post,
            "/api/faces/create_person".into(),
            Some(json!({"face_ids":frozen(),"name":name()})),
        ),
        _ => (
            Method::Post,
            "/api/faces/detach".into(),
            Some(json!({"face_ids":frozen()})),
        ),
    };
    let groups = face_groups(&faces, group());
    let all_ids = faces.iter().map(|f| f.id).collect::<Vec<_>>();
    rsx! {section{aria_label:if suggested{"Suggested faces"}else{"Faces"},
        div{class:"library-toolbar",
            if !suggested{Select{id:"face-sort",label:"Sort faces",value:sort(),options:vec![Choice::new("id_desc","Newest added"),Choice::new("date_desc","Newest photo"),Choice::new("date_asc","Oldest photo")],onchange:move |v:String|{save_preference("personFacesSortBy",&v);sort.set(v);selected.set(vec![]);}}}
            else{label{"Suggestion limit" input{r#type:"range",min:"10",max:"300",step:"10",value:limit(),onchange:move |e|{if let Ok(v)=e.value().parse::<i64>(){let v=v.clamp(10,300);limit.set(v);save_preference("personSuggestedFacesLimit",&v.to_string());}}}}}
            Button{variant:ButtonVariant::Quiet,onclick:move |_|refresh+=1,if suggested{"Refresh Suggestions"}else{"Refresh faces"}}
            Button{variant:ButtonVariant::Quiet,onclick:move |_|group.set(!group()),if group(){"Show flat faces"}else{"Group by video"}}
            if !config.presentation_mode{Button{variant:ButtonVariant::Quiet,onclick:move |_|{if selected.read().len()==all_ids.len(){selected.set(vec![]);}else{selected.set(all_ids.clone());}},"Select all / none"}}
        }
        if let Some(e)=error(){p{role:"alert","{e}"}}
        if !config.presentation_mode && !selected.read().is_empty(){div{class:"library-toolbar",strong{"{selected.read().len()} selected"}
            if suggested && person_id.is_some(){Button{onclick:move |_|{frozen.set(selected());target.set(person_id);action.set("assign".into());},"Assign to this person"}}
            for (key,label) in [("assign","Assign"),("create_person","Create New Person"),("detach","Detach"),("delete","Delete Faces")]{Button{variant:if key=="delete"{ButtonVariant::Danger}else{ButtonVariant::Secondary},onclick:move |_|{frozen.set(selected());target.set(None);name.set(String::new());action.set(key.into());},"{label}"}}
            if person_id.is_some(){Button{disabled:selected.read().len()!=1 || profile_busy(),onclick:move |_|{if let Some(id)=selected.read().first(){mutate_profile.call(*id);}},"Set as Profile"}}
        }}
        if suggested && suggestions.pending(){p{role:"status","Loading suggestions…"}}
        if suggested && let Some(Err(e))=suggestions(){p{role:"alert","{e}"}}
        if faces.is_empty() && !state.loading && !suggestions.pending(){p{"No faces to display."}}
        for (media,items) in groups{section{key:"{media}",class:"face-group",
            if group() && items.iter().any(|f|f.timestamp.is_some()){FaceSource{media}}
            div{class:"face-grid",for face in items{FaceTile{key:"{face.id}",face:face.clone(),selected:selected.read().contains(&face.id),ontoggle:move |id|toggle(&mut selected,id),onprofile:person_id.map(|_|EventHandler::new(move |id|mutate_profile.call(id)))}}}
        }}
        if !suggested{InfiniteList{item_count:state.items.len(),has_more:pager.has_more(),loading:state.loading,error:state.error,cursor_key:pager.cursor_key(),onloadmore:move |_|pager.more(),div{}}}
        ActionDialog{open:!action().is_empty(),title:match action().as_str(){"assign"=>"Assign Faces","create_person"=>"Create New Person","delete"=>"Delete Faces",_=>"Detach Faces"},path,method,body,valid:action()!="assign" || target().is_some(),destructive:action()=="delete",onclose:move |_|action.set(String::new()),ondone:move |value:serde_json::Value|{selected.set(vec![]);refresh+=1;onchanged.call(());if person_id.is_none() && action()=="create_person" && let Some(id)=value["id"].as_i64(){nav.push(Route::PersonDetail{id:id.to_string()});}},
            p{"{frozen.read().len()} faces selected."}
            if action()=="assign"{PersonPicker{target}}
            if action()=="create_person"{TextField{id:"new-person-name",label:"Person name",value:name(),oninput:move |v|name.set(v)}}
            if action()=="delete"{p{"Delete the selected faces? This cannot be undone."}}
        }
    }}
}
fn face_groups(faces: &[FaceRead], group: bool) -> Vec<(i64, Vec<FaceRead>)> {
    let mut result: Vec<(i64, Vec<FaceRead>)> = vec![];
    for face in faces {
        let key = if group && face.timestamp.is_some() {
            face.media_id
        } else {
            -face.id
        };
        if let Some((_, items)) = result.iter_mut().find(|(id, _)| *id == key) {
            items.push(face.clone());
        } else {
            result.push((key, vec![face.clone()]));
        }
    }
    result
}
#[component]
fn FaceSource(media: i64) -> Element {
    let api = use_context::<ApiClient>();
    let detail = use_resource(move || async move {
        let abort = RequestAbort::new();
        api.media(media, abort.signal()).await
    });
    rsx! {h3{Link{to:Route::MediaDetail{id:media.to_string(),params:RouteQuery::default()},if let Some(Ok(detail))=detail(){"{detail.media.filename}"}else{"Source video"}}}}
}
#[component]
pub fn FaceTile(
    face: FaceRead,
    selected: bool,
    ontoggle: EventHandler<i64>,
    #[props(default)] onprofile: Option<EventHandler<i64>>,
) -> Element {
    let config = use_context::<RuntimeConfig>();
    let store = use_library_store();
    let mut navigation = store.navigation;
    let route = use_route::<Route>();
    let nav = use_navigator();
    let id = face.id;
    let target = Route::MediaDetail {
        id: face.media_id.to_string(),
        params: RouteQuery(
            face.timestamp
                .map(|t| vec![("t".into(), t.to_string())])
                .unwrap_or_default(),
        ),
    };
    rsx! {article{class:if selected{"face-tile selected"}else{"face-tile"},"data-face-id":"{id}",
        a{href:target.to_string(),aria_label:format!("Open face {id} source media"),onclick:move |e|{if !e.modifiers().ctrl() && !e.modifiers().meta(){e.prevent_default();navigation.set(MediaNavigation{key:String::new(),ids:vec![face.media_id],return_to:route.to_string()});nav.push(target.clone());}},img{src:thumbnail_url(&face.thumbnail_path),alt:format!("Face {id}"),loading:"lazy"}}
        if !config.presentation_mode{input{class:"face-select",r#type:"checkbox",aria_label:format!("Select face {id}"),checked:selected,onchange:move |_|ontoggle.call(id)}if let Some(handler)=onprofile{button{r#type:"button",class:"face-profile",aria_label:format!("Set face {id} as profile"),onclick:move |_|handler.call(id),"★"}}}
        if let Some(t)=face.timestamp{span{class:"face-time","{crate::search::scene_time(t)}"}}
        if let Some(score)=face.similarity{span{class:"face-score","{score:.1}%"}}
    }}
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn groups_video_faces_without_combining_still_photos() {
        let face = |id, media, time| FaceRead {
            id,
            media_id: media,
            thumbnail_path: "x".into(),
            similarity: None,
            timestamp: time,
        };
        let groups = face_groups(
            &[
                face(1, 5, Some(0.0)),
                face(2, 5, Some(2.0)),
                face(3, 6, None),
                face(4, 6, None),
            ],
            true,
        );
        assert_eq!(groups.len(), 3);
        assert_eq!(groups[0].1.len(), 2);
    }
}
