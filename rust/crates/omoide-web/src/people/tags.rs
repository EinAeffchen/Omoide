use crate::{
    api::{ApiClient, Method, RequestAbort},
    library::use_library_store,
    routes::Route,
    ui::{Autocomplete, AutocompleteSelection, Button, ButtonVariant, Choice, TextField},
};
use dioxus::prelude::*;
use omoide_types::TagSimple;

#[component]
pub fn FilterPicker(
    label: String,
    kind: String,
    mut selected: Signal<Vec<Choice>>,
    #[props(default)] exclude: Option<i64>,
) -> Element {
    let api = use_context::<ApiClient>();
    let mut query = use_signal(String::new);
    let kind_query = kind.clone();
    let data = use_resource(move || {
        let q = query();
        let kind = kind_query.clone();
        async move {
            let abort = RequestAbort::new();
            #[cfg(target_arch = "wasm32")]
            gloo_timers::future::TimeoutFuture::new(300).await;
            if kind == "person" {
                api.people_options(&q, abort.signal()).await.map(|people| {
                    people
                        .into_iter()
                        .filter(|p| Some(p.id) != exclude)
                        .map(|p| {
                            Choice::new(
                                p.id.to_string(),
                                p.name.unwrap_or_else(|| "Unnamed person".into()),
                            )
                        })
                        .collect::<Vec<_>>()
                })
            } else {
                api.tag_options(&q, abort.signal()).await.map(|tags| {
                    tags.into_iter()
                        .map(|t| Choice::new(t.name.clone(), t.name))
                        .collect()
                })
            }
        }
    });
    let options = data()
        .and_then(Result::ok)
        .unwrap_or_default()
        .into_iter()
        .filter(|v| !selected.read().iter().any(|s| s.value == v.value))
        .collect::<Vec<_>>();
    let choices = options.clone();
    rsx! {div{class:"people-filter",Autocomplete{id:format!("filter-{kind}-{}",label.replace(' ',"-")),label,value:query(),options,loading:data.pending(),oninput:move |v|query.set(v),onselect:move |v|{if let AutocompleteSelection::Existing(id)=v && let Some(choice)=choices.iter().find(|c|c.value==id){selected.write().push(choice.clone());query.set(String::new());}}}
        div{class:"library-toolbar",for choice in selected(){Button{key:"{choice.value}",variant:ButtonVariant::Quiet,onclick:{let value=choice.value.clone();move |_|selected.write().retain(|v|v.value!=value)},"Remove {choice.label}"}}}
        if let Some(Err(e))=data(){p{role:"alert","{e}"}}
    }}
}
#[component]
pub fn PersonPicker(
    mut target: Signal<Option<i64>>,
    #[props(default)] exclude: Option<i64>,
) -> Element {
    let api = use_context::<ApiClient>();
    let mut query = use_signal(String::new);
    let data = use_resource(move || {
        let query = query();
        async move {
            if query.trim().len() < 2 {
                return Ok(vec![]);
            }
            let abort = RequestAbort::new();
            #[cfg(target_arch = "wasm32")]
            gloo_timers::future::TimeoutFuture::new(300).await;
            api.people_options(&query, abort.signal()).await
        }
    });
    rsx! {TextField{id:"person-picker",label:"Search for person",value:query(),oninput:move |v|{target.set(None);query.set(v);},hint:"Type at least two characters"}
        if data.pending(){p{role:"status","Searching people…"}}
        if let Some(Err(e))=data(){p{role:"alert","{e}"}}
        if let Some(Ok(people))=data(){div{class:"person-choices",for p in people.into_iter().filter(|p|Some(p.id)!=exclude){label{input{r#type:"radio",name:"person-choice",checked:target()==Some(p.id),onchange:move |_|target.set(Some(p.id))}{p.name.unwrap_or_else(||"Unnamed person".into())}}}}}
    }
}
#[component]
pub fn TagsEditor(
    owner: String,
    id: i64,
    tags: Vec<TagSimple>,
    onchange: EventHandler<()>,
) -> Element {
    let api = use_context::<ApiClient>();
    let config = use_context::<crate::config::RuntimeConfig>();
    let mut library = use_library_store();
    let mut query = use_signal(String::new);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let mut created = use_signal(|| None::<TagSimple>);
    let data = use_resource(move || {
        let q = query();
        let _ = (library.tag_version)();
        async move {
            let abort = RequestAbort::new();
            #[cfg(target_arch = "wasm32")]
            gloo_timers::future::TimeoutFuture::new(300).await;
            api.tag_options(&q, abort.signal()).await
        }
    });
    let available = data().and_then(Result::ok).unwrap_or_default();
    let options = available
        .iter()
        .filter(|v| !tags.iter().any(|t| t.id == v.id))
        .map(|t| Choice::new(t.id.to_string(), &t.name))
        .collect();
    let add_owner = owner.clone();
    let existing_tags = tags.clone();
    let add = use_callback(move |selection: AutocompleteSelection| {
        if *busy.peek()
            || config.presentation_mode
            || data.pending()
            || !data.read().as_ref().is_some_and(Result::is_ok)
        {
            return;
        }
        let candidate = match selection {
            AutocompleteSelection::Existing(id) => {
                available.iter().find(|t| t.id.to_string() == id).cloned()
            }
            AutocompleteSelection::Create(name) => {
                let name = name.trim().to_lowercase();
                if name.is_empty() || existing_tags.iter().any(|t| t.name.to_lowercase() == name) {
                    return;
                }
                Some(
                    created
                        .peek()
                        .clone()
                        .filter(|t| t.name == name)
                        .unwrap_or(TagSimple { id: 0, name }),
                )
            }
        };
        let Some(tag) = candidate else {
            return;
        };
        busy.set(true);
        error.set(None);
        let owner = add_owner.clone();
        spawn(async move {
            let result = if tag.id == 0 {
                api.create_tag(&tag.name).await.map(|t| TagSimple {
                    id: t.id,
                    name: t.name,
                })
            } else {
                Ok(tag)
            };
            let result = match result {
                Ok(tag) => {
                    created.set(Some(tag.clone()));
                    api.action(
                        Method::Post,
                        &format!("/api/tags/{owner}/{id}/{}", tag.id),
                        None,
                    )
                    .await
                }
                Err(e) => Err(e),
            };
            busy.set(false);
            match result {
                Ok(_) => {
                    query.set(String::new());
                    created.set(None);
                    library.tag_version += 1;
                    onchange.call(());
                }
                Err(e) => error.set(Some(e.message)),
            }
        });
    });
    let remove = use_callback(move |tag: i64| {
        if *busy.peek() || config.presentation_mode {
            return;
        }
        busy.set(true);
        error.set(None);
        let owner = owner.clone();
        spawn(async move {
            let result = api
                .action(
                    Method::Delete,
                    &format!("/api/tags/{owner}/{id}/{tag}"),
                    None,
                )
                .await;
            busy.set(false);
            match result {
                Ok(_) => {
                    library.tag_version += 1;
                    onchange.call(());
                }
                Err(e) => error.set(Some(e.message)),
            }
        });
    });
    rsx! {section{aria_label:"Tags",if !config.presentation_mode{Autocomplete{id:format!("tag-editor-{id}"),label:"Add or create a tag",value:query(),options,disabled:busy(),loading:data.pending(),allow_create:!data.pending() && data.read().as_ref().is_some_and(Result::is_ok),oninput:move |v|query.set(v),onselect:move |v|add.call(v)}}
        if let Some(e)=error(){p{role:"alert","{e}"}}
        div{class:"detail-tag-list",for tag in tags{div{class:"detail-tag",key:"{tag.id}",Link{to:Route::TagDetail{id:tag.id.to_string()},"{tag.name}"}if !config.presentation_mode{button{r#type:"button",aria_label:"Remove tag {tag.name}",disabled:busy(),onclick:move |_|remove.call(tag.id),"×"}}}}}
    }}
}
