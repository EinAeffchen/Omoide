use super::toggle;
use crate::{
    actions::ActionDialog,
    api::{ApiClient, Method, Query, RequestAbort},
    config::RuntimeConfig,
    data::{PageCache, use_paged_cached},
    interop::thumbnail_url,
    library::{MediaNavigation, preference, save_preference, use_library_store},
    routes::{Route, RouteQuery},
    ui::{Button, ButtonVariant, Choice, InfiniteList, Select, TextField},
};
use dioxus::prelude::*;
use omoide_types::FaceRead;
use serde_json::json;
use std::{cell::RefCell, collections::HashMap, rc::Rc};

#[derive(Clone, Default)]
pub struct FaceReviewStore {
    pages: PageCache<FaceRead>,
    reviews: Rc<RefCell<HashMap<String, ReviewSnapshot>>>,
}
impl FaceReviewStore {
    pub(crate) fn faces_changed(&self, ids: &[i64]) {
        self.pages.borrow_mut().clear();
        for snapshot in self.reviews.borrow_mut().values_mut() {
            snapshot.selected.retain(|id| !ids.contains(id));
            snapshot.hidden.retain(|id| !ids.contains(id));
            if let Some(undo) = &mut snapshot.undo {
                undo.ids.retain(|id| !ids.contains(id));
                if undo.ids.is_empty() {
                    snapshot.undo = None;
                }
            }
        }
    }
}

#[derive(Clone, Default)]
struct ReviewSnapshot {
    selected: Vec<i64>,
    hidden: Vec<i64>,
    choice: Option<PersonOption>,
    undo: Option<UndoMove>,
    scroll: f64,
    ungrouped: bool,
    search: String,
}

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
    let review_store = use_context::<FaceReviewStore>();
    let review_key = format!("{person_id:?}:{suggested}:{pinned_media:?}");
    let snapshot = review_store
        .reviews
        .borrow()
        .get(&review_key)
        .cloned()
        .unwrap_or_default();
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
    let pager = use_paged_cached::<FaceRead>(
        if suggested { String::new() } else { path },
        Query::default()
            .push("limit", 20)
            .push("sort_by", sort())
            .optional("media_id", pinned_media),
        revision + refresh(),
        Some(review_store.pages.clone()),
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
    let mut selected = use_signal(|| snapshot.selected.clone());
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
        if suggested && !suggestions.pending() || !suggested && (pager.state)().initialized {
            selected.write().retain(|id| ids.contains(id));
        }
    }));
    let nav = use_navigator();
    let mut frozen = use_signal(Vec::<i64>::new);
    let mut action = use_signal(String::new);
    let mut name = use_signal(String::new);
    let choice = use_signal(|| snapshot.choice.clone());
    let search = use_signal(|| snapshot.search.clone());
    let mut hidden = use_signal(|| snapshot.hidden.clone());
    let mut undo = use_signal(|| snapshot.undo.clone());
    let mut group = use_signal(|| !snapshot.ungrouped);
    let mut restore = use_signal(|| snapshot.scroll > 0.0);
    use_effect(move || {
        if !restore() {
            return;
        }
        let ready = if suggested {
            matches!(suggestions.read().as_ref(), Some(Ok(_)))
        } else {
            pager.state.read().initialized
        };
        if ready {
            crate::library::scroll_to(snapshot.scroll);
            restore.set(false);
        }
    });
    let faces_changed = {
        let store = review_store.clone();
        use_callback(move |ids: Vec<i64>| {
            store.faces_changed(&ids);
            onchanged.call(());
        })
    };
    use_drop(move || {
        review_store.reviews.borrow_mut().insert(
            review_key,
            ReviewSnapshot {
                selected: selected.peek().clone(),
                hidden: hidden.peek().clone(),
                choice: choice.peek().clone(),
                undo: undo.peek().clone(),
                scroll: crate::library::scroll_y(),
                ungrouped: !*group.peek(),
                search: search.peek().clone(),
            },
        );
    });
    let mut busy = use_signal(|| false);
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
    // Faces assigned or detached here leave the grid without reloading it,
    // so the scroll position survives and Undo can bring them back (U6).
    let visible = faces
        .iter()
        .filter(|f| !hidden.read().contains(&f.id))
        .cloned()
        .collect::<Vec<_>>();
    let groups = face_groups(&visible, group());
    let all_ids = visible.iter().map(|f| f.id).collect::<Vec<_>>();
    let count = selected.read().len();
    let moved = use_callback(move |(ids, to, label): (Vec<i64>, Option<i64>, String)| {
        if busy() || config.presentation_mode || ids.is_empty() {
            return;
        }
        busy.set(true);
        error.set(None);
        spawn(async move {
            let result = match to {
                Some(person) => {
                    api.action(
                        Method::Post,
                        "/api/faces/assign",
                        Some(json!({"face_ids":ids,"person_id":person})),
                    )
                    .await
                }
                None => {
                    api.action(
                        Method::Post,
                        "/api/faces/detach",
                        Some(json!({"face_ids":ids})),
                    )
                    .await
                }
            };
            busy.set(false);
            match result {
                Ok(_) => {
                    hidden.write().extend(ids.iter().copied());
                    selected.write().retain(|id| !ids.contains(id));
                    // Undo returns faces to where they came from: this person,
                    // or unassigned. Suggestions come from several people.
                    undo.set((!suggested).then_some(UndoMove {
                        ids: ids.clone(),
                        back_to: person_id,
                        label,
                    }));
                    faces_changed.call(ids);
                }
                Err(e) => error.set(Some(e.message)),
            }
        });
    });
    let undo_last = move |_| {
        let Some(last) = undo() else { return };
        if busy() {
            return;
        }
        busy.set(true);
        error.set(None);
        spawn(async move {
            let result = match last.back_to {
                Some(person) => {
                    api.action(
                        Method::Post,
                        "/api/faces/assign",
                        Some(json!({"face_ids":last.ids,"person_id":person})),
                    )
                    .await
                }
                None => {
                    api.action(
                        Method::Post,
                        "/api/faces/detach",
                        Some(json!({"face_ids":last.ids})),
                    )
                    .await
                }
            };
            busy.set(false);
            match result {
                Ok(_) => {
                    hidden.write().retain(|id| !last.ids.contains(id));
                    undo.set(None);
                    faces_changed.call(last.ids);
                }
                Err(e) => error.set(Some(e.message)),
            }
        });
    };
    let chosen = choice();
    let editable = !config.presentation_mode;
    rsx! {section{class:if editable{"face-review"}else{"face-review read-only"},aria_label:if suggested{crate::i18n::t("Suggested faces")}else{crate::i18n::t("Faces")},
        div{class:"library-toolbar",
            if !suggested{Select{id:"face-sort",label:crate::i18n::t("Sort faces"),value:sort(),options:vec![Choice::new("id_desc",crate::i18n::t("Newest added")),Choice::new("date_desc",crate::i18n::t("Newest photo")),Choice::new("date_asc",crate::i18n::t("Oldest photo"))],onchange:move |v:String|{save_preference("personFacesSortBy",&v);sort.set(v);selected.set(vec![]);}}}
            else{label{class:"face-limit",{crate::i18n::t("Suggestion limit")} input{r#type:"range",min:"10",max:"300",step:"10",value:limit(),onchange:move |e|{if let Ok(v)=e.value().parse::<i64>(){let v=v.clamp(10,300);limit.set(v);save_preference("personSuggestedFacesLimit",&v.to_string());}}}}}
            crate::ui::Switch{label:crate::i18n::t("Group video faces"),checked:group(),onchange:move |v:bool|group.set(v)}
            crate::library::DensityToggle{}
            if suggested{Button{variant:ButtonVariant::Quiet,onclick:move |_|refresh+=1,{crate::i18n::t("Refresh suggestions")}}}
        }
        if let Some(e)=error(){p{role:"alert","{e}"}}
        div{class:"face-review-body",
            div{class:"face-review-grid",
                if suggested && suggestions.pending(){p{role:"status",{crate::i18n::t("Loading suggestions…")}}}
                if suggested && let Some(Err(e))=suggestions(){p{role:"alert","{e}"}}
                if visible.is_empty() && !state.loading && !suggestions.pending(){div{class:"empty-state",h2{{crate::i18n::t("No faces to review")}}p{if person_id.is_some(){{crate::i18n::t("This person has no faces in this view.")}}else{{crate::i18n::t("Every detected face is assigned to a person.")}}}}}
                for (media,items) in groups{section{key:"{media}",class:"face-group",
                    if group() && items.iter().any(|f|f.timestamp.is_some()){FaceSource{media}}
                    div{class:"face-grid",for face in items{FaceTile{key:"{face.id}",face:face.clone(),selected:selected.read().contains(&face.id),ontoggle:move |id|toggle(&mut selected,id),onprofile:person_id.map(|_|EventHandler::new(move |id|mutate_profile.call(id)))}}}
                }}
                if !suggested{InfiniteList{item_count:state.items.len(),has_more:pager.has_more(),loading:state.loading,error:state.error,cursor_key:pager.cursor_key(),onloadmore:move |_|pager.more(),div{}}}
            }
            if editable{aside{class:if count>0{"assign-panel has-selection"}else{"assign-panel"},aria_label:crate::i18n::t("Assign selected faces"),
                div{class:"assign-panel-head",
                    strong{if count==0{{crate::i18n::t("No faces selected")}}else if count==1{{crate::i18n::t("1 face selected")}}else{{crate::i18n::tr("{0} faces selected", &[("0", format!("{:}", count))])}}}
                    if count>0{Button{variant:ButtonVariant::Quiet,onclick:move |_|selected.set(vec![]),{crate::i18n::t("Clear")}}}
                    else if !all_ids.is_empty(){Button{variant:ButtonVariant::Quiet,onclick:move |_|selected.set(all_ids.clone()),{crate::i18n::t("Select all")}}}
                }
                if count==0{p{class:"assign-hint",{crate::i18n::t("Select faces in the grid, then choose who they show.")}}}
                if let Some(last)=undo(){div{class:"undo-bar",role:"status",
                    span{"{last.label}"}
                    Button{variant:ButtonVariant::Secondary,disabled:busy(),onclick:undo_last,crate::ui::Icon{kind:crate::ui::IconKind::Undo}{crate::i18n::t("Undo")}}
                }}
                if suggested && person_id.is_some(){Button{disabled:count==0 || busy(),onclick:move |_|{let ids=selected();let n=ids.len();moved.call((ids,person_id,crate::i18n::tr("Assigned {0} faces to this person.", &[("0", format!("{:}", n))])));},{crate::i18n::t("Assign to this person")}}}
                else{
                    PersonChooser{choice,exclude:person_id,search}
                    if let Some(target)=chosen.as_ref(){
                        Link{to:Route::PersonDetail{id:target.id.to_string()},{crate::i18n::tr("Open {0}", &[("0",target.name.clone())])}}
                    }
                    div{class:"assign-actions",
                    Button{disabled:count==0 || chosen.is_none() || busy(),loading:busy(),onclick:move |_|{
                        let Some(target)=choice() else {return};let ids=selected();let n=ids.len();remember_person(&target);
                        moved.call((ids,Some(target.id),crate::i18n::tr("Assigned {0} {1} to {2}.", &[("0", format!("{:}", n)), ("1", crate::i18n::text(if n==1{"face"}else{"faces"}).to_string()), ("2", target.name.to_string())])));
                    },if let Some(target)=chosen.as_ref(){{crate::i18n::tr("Assign to {0}", &[("0", target.name.to_string())])}}else{{crate::i18n::t("Choose a person")}}}
                    Button{variant:ButtonVariant::Secondary,disabled:count==0,onclick:move |_|{frozen.set(selected());name.set(String::new());action.set("create_person".into());},{crate::i18n::t("New person…")}}
                    }
                }
                div{class:"assign-panel-more",
                    if person_id.is_some() && !suggested{Button{variant:ButtonVariant::Secondary,disabled:count!=1 || profile_busy(),onclick:move |_|{if let Some(id)=selected.read().first(){mutate_profile.call(*id);}},{crate::i18n::t("Set as profile")}}}
                    if person_id.is_some() && !suggested{Button{variant:ButtonVariant::Secondary,disabled:count==0 || busy(),onclick:move |_|{let ids=selected();let n=ids.len();moved.call((ids,None,crate::i18n::tr("Removed {0} {1} from this person.", &[("0", format!("{:}", n)), ("1", crate::i18n::text(if n==1{"face"}else{"faces"}).to_string())])));},{crate::i18n::t("Not this person")}}}
                    Button{variant:ButtonVariant::Danger,disabled:count==0,onclick:move |_|{frozen.set(selected());action.set("delete".into());},{crate::i18n::t("Delete faces…")}}
                }
            }}
        }
        ActionDialog{open:!action().is_empty(),title:match action().as_str(){"create_person"=>crate::i18n::text("Create New Person"),_=>crate::i18n::text("Delete Faces")},path,method,body,valid:action()!="create_person" || !name().trim().is_empty(),destructive:action()=="delete",onclose:move |_|action.set(String::new()),ondone:move |value:serde_json::Value|{
                let ids=frozen();hidden.write().extend(ids.iter().copied());selected.write().retain(|id|!ids.contains(id));undo.set(None);faces_changed.call(ids);
                if person_id.is_none() && action()=="create_person" && let Some(id)=value["id"].as_i64(){nav.push(Route::PersonDetail{id:id.to_string()});}},
            p{{crate::i18n::tr("{0} faces selected.", &[("0", format!("{:}", frozen.read().len()))])}}
            if action()=="create_person"{TextField{id:"new-person-name",label:crate::i18n::t("Person name"),value:name(),oninput:move |v|name.set(v)}}
            if action()=="delete"{p{{crate::i18n::t("Delete the selected faces? This cannot be undone.")}}}
        }
    }}
}
/// A person shown in the assignment picker, with a portrait for recognition.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PersonOption {
    pub id: i64,
    pub name: String,
    #[serde(default)]
    pub thumb: Option<String>,
    #[serde(default)]
    pub count: Option<i64>,
}
impl From<omoide_types::PersonRead> for PersonOption {
    fn from(p: omoide_types::PersonRead) -> Self {
        Self {
            id: p.id,
            name: p
                .name
                .filter(|n| !n.trim().is_empty())
                .unwrap_or_else(|| crate::i18n::tr("Unnamed #{0}", &[("0", format!("{:}", p.id))])),
            thumb: p.profile_face.map(|f| f.thumbnail_path),
            count: p.appearance_count,
        }
    }
}
const RECENT_KEY: &str = "recentAssignPeople";
fn recent_people() -> Vec<PersonOption> {
    preference(RECENT_KEY)
        .and_then(|v| serde_json::from_str(&v).ok())
        .unwrap_or_default()
}
/// The last eight people faces were assigned to, newest first.
fn remember_person(person: &PersonOption) {
    let mut recent = recent_people();
    recent.retain(|p| p.id != person.id);
    recent.insert(0, person.clone());
    recent.truncate(8);
    if let Ok(json) = serde_json::to_string(&recent) {
        save_preference(RECENT_KEY, &json);
    }
}
/// Portrait list: recent people and the people with the most media before
/// typing, matching names after two characters.
#[component]
pub fn PersonChooser(
    mut choice: Signal<Option<PersonOption>>,
    #[props(default)] search: Option<Signal<String>>,
    #[props(default)] exclude: Option<i64>,
) -> Element {
    let api = use_context::<ApiClient>();
    let local_query = use_signal(String::new);
    let mut query = search.unwrap_or(local_query);
    let recent = use_hook(recent_people);
    let frequent = use_resource(move || async move {
        let abort = RequestAbort::new();
        api.get::<omoide_types::CursorPage<omoide_types::PersonRead>>(
            "/api/person/",
            Query::default()
                .push("sort", "appearances_desc")
                .push("limit", 12),
            abort.signal(),
        )
        .await
        .map(|p| p.items)
    });
    let found = use_resource(move || {
        let query = query();
        async move {
            if query.trim().chars().count() < 2 {
                return Ok(vec![]);
            }
            #[cfg(target_arch = "wasm32")]
            gloo_timers::future::TimeoutFuture::new(250).await;
            let abort = RequestAbort::new();
            api.people_options(query.trim(), abort.signal()).await
        }
    });
    let searching = query().trim().chars().count() >= 2;
    let loading = found.state()() == UseResourceState::Pending;
    let mut sections: Vec<(&str, Vec<PersonOption>)> = vec![];
    if searching {
        // The resource retains the last query's results during the debounce.
        if !loading && let Some(Ok(matches)) = found() {
            sections.push((
                crate::i18n::text("Matches"),
                matches
                    .into_iter()
                    .filter(|p| Some(p.id) != exclude)
                    .map(PersonOption::from)
                    .collect(),
            ));
        }
    } else {
        let recent = recent
            .iter()
            .filter(|p| Some(p.id) != exclude)
            .cloned()
            .collect::<Vec<_>>();
        let frequent = frequent()
            .and_then(Result::ok)
            .unwrap_or_default()
            .into_iter()
            .map(PersonOption::from)
            .filter(|p| Some(p.id) != exclude && !recent.iter().any(|r| r.id == p.id))
            .collect::<Vec<_>>();
        if !recent.is_empty() {
            sections.push((crate::i18n::text("Recent"), recent));
        }
        sections.push((crate::i18n::text("Most media"), frequent));
    }
    let selected = choice().map(|c| c.id);
    rsx! {div{class:"person-chooser",
        TextField{id:"assign-person-search",label:crate::i18n::t("Who is this?"),value:query(),oninput:move |v|{choice.set(None);query.set(v);},hint:crate::i18n::t("Type a name, or pick a portrait")}
        if searching && loading{p{role:"status",{crate::i18n::t("Searching people…")}}}
        else if searching && let Some(Err(e))=found(){p{role:"alert","{e}"}}
        for (title,people) in sections{
            if !people.is_empty(){h3{class:"person-chooser-title","{title}"}
                ul{class:"person-options",role:"listbox",aria_label:"{title}",
                    for person in people{li{key:"{title}-{person.id}",
                        button{r#type:"button",class:"person-option",role:"option",aria_label:"{person.name}",aria_selected:(selected==Some(person.id)).to_string(),onclick:{let person=person.clone();move |_|choice.set(Some(person.clone()))},
                            if let Some(thumb)=person.thumb.clone(){img{src:thumbnail_url(&thumb),alt:"",loading:"lazy"}}else{span{class:"person-option-blank",aria_hidden:"true"}}
                            span{class:"person-option-name","{person.name}"}
                            if let Some(n)=person.count{span{class:"person-option-count","{n}"}}
                        }
                    }}
                }
            }
            else if searching{p{class:"assign-hint",{crate::i18n::tr("No people match “{0}”.", &[("0", format!("{:}", query))])}}}
        }
    }}
}
#[derive(Clone, PartialEq)]
struct UndoMove {
    ids: Vec<i64>,
    back_to: Option<i64>,
    label: String,
}
/// Video faces are grouped by their source video when grouping is on. Every
/// other face joins the run of ungrouped faces next to it, so still photos
/// share one grid instead of one row per photo (U1). Run keys are the
/// negated id of their first face and never collide with media ids.
fn face_groups(faces: &[FaceRead], group: bool) -> Vec<(i64, Vec<FaceRead>)> {
    let mut result: Vec<(i64, Vec<FaceRead>)> = vec![];
    for face in faces {
        if group && face.timestamp.is_some() {
            if let Some((_, items)) = result.iter_mut().find(|(id, _)| *id == face.media_id) {
                items.push(face.clone());
            } else {
                result.push((face.media_id, vec![face.clone()]));
            }
        } else if let Some((key, items)) = result.last_mut()
            && *key < 0
        {
            items.push(face.clone());
        } else {
            result.push((-face.id, vec![face.clone()]));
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
    rsx! {h3{Link{to:Route::MediaDetail{id:media.to_string(),params:RouteQuery::default()},if let Some(Ok(detail))=detail(){"{detail.media.filename}"}else{{crate::i18n::t("Source video")}}}}}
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
    let href = target.to_string();
    let open = use_callback(move |e: MouseEvent| {
        if !e.modifiers().ctrl() && !e.modifiers().meta() {
            e.prevent_default();
            navigation.set(MediaNavigation {
                key: String::new(),
                ids: vec![face.media_id],
                return_to: route.to_string(),
            });
            nav.push(target.clone());
        }
    });
    let img = rsx! {FaceImage{src:thumbnail_url(&face.thumbnail_path),alt:crate::i18n::tr("Face {0}", &[("0", format!("{:}", id))])}};
    // In review the whole tile selects; a corner link opens the source (U6).
    rsx! {article{class:if selected{"face-tile selected"}else{"face-tile"},"data-face-id":"{id}",
        if config.presentation_mode{a{href,aria_label:crate::i18n::tr("Open face {0} source media", &[("0", format!("{:}", id))]),onclick:move |e|open.call(e),{img}}}
        else{
            button{r#type:"button",class:"face-pick",role:"checkbox",aria_checked:selected.to_string(),aria_label:crate::i18n::tr("Select face {0}", &[("0", format!("{:}", id))]),onclick:move |_|ontoggle.call(id),{img}
                span{class:"face-check",aria_hidden:"true",if selected{crate::ui::Icon{kind:crate::ui::IconKind::Check}}}
            }
            a{class:"face-open",href,aria_label:crate::i18n::tr("Open face {0} source media", &[("0", format!("{:}", id))]),title:crate::i18n::t("Open source photo"),onclick:move |e|open.call(e),crate::ui::Icon{kind:crate::ui::IconKind::Image}}
            if let Some(handler)=onprofile{button{r#type:"button",class:"face-profile",aria_label:crate::i18n::tr("Set face {0} as profile", &[("0", format!("{:}", id))]),title:crate::i18n::t("Set as profile picture"),onclick:move |_|handler.call(id),"★"}}
        }
        if let Some(t)=face.timestamp{span{class:"face-time","{crate::search::scene_time(t)}"}}
        if let Some(score)=face.similarity{div{class:"face-similarity",title:crate::i18n::tr("{0}% similar", &[("0", format!("{:.1}", score))]),
            span{class:"similar-meter",role:"meter",aria_label:crate::i18n::t("Face similarity"),aria_valuemin:"0",aria_valuemax:"100",aria_valuenow:score.clamp(0.0,100.0).to_string(),aria_valuetext:crate::i18n::tr("{0}% similar", &[("0", format!("{:.1}", score))]),span{style:format!("width:{}%",score.clamp(0.0,100.0))}}
        }}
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
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].1.len(), 2);
        assert_eq!(groups[1].1.len(), 2, "still photos share one grid");
        let flat = face_groups(
            &[face(1, 5, Some(0.0)), face(3, 6, None), face(4, 7, None)],
            false,
        );
        assert_eq!(flat.len(), 1);
        assert_eq!(flat[0].1.len(), 3);
    }
}

/// A face crop that keeps its square when the thumbnail file is missing,
/// instead of showing alt text under the tile overlays (U1).
#[component]
fn FaceImage(src: String, alt: String) -> Element {
    let mut failed = use_signal(|| false);
    rsx! {if failed(){span{class:"face-missing",role:"img",aria_label:"{alt}: preview unavailable",crate::ui::Icon{kind:crate::ui::IconKind::ImageOff}}}else{img{src,alt,loading:"lazy",onerror:move |_|failed.set(true)}}}
}
