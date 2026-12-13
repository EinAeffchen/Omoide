use super::{model::scene_timestamp, use_search_store};
use crate::{
    api::ApiClient,
    config::RuntimeConfig,
    interop::thumbnail_url,
    library::{MediaNavigation, use_library_store},
    routes::{Route, RouteQuery},
    ui::{Button, ButtonVariant, Dialog, Icon, IconKind},
};
use dioxus::prelude::*;
use omoide_types::{PersonRead, SceneSearchResult, TagSearchHit};

#[component]
pub fn PersonResultCard(
    person: PersonRead,
    #[props(default)] selectable: bool,
    #[props(default)] selected: bool,
    #[props(default)] ontoggle: EventHandler<i64>,
) -> Element {
    let api = use_context::<ApiClient>();
    let config = use_context::<RuntimeConfig>();
    let mut store = use_search_store();
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let favorite = store
        .person_favorites
        .read()
        .get(&person.id)
        .copied()
        .unwrap_or(person.is_favorite);
    let named = person.name.as_deref().is_some_and(|n| !n.trim().is_empty());
    let label = person
        .name
        .clone()
        .filter(|_| named)
        .unwrap_or_else(|| crate::i18n::text("Unnamed").into());
    let initials = label
        .split_whitespace()
        .filter_map(|p| p.chars().next())
        .take(2)
        .collect::<String>()
        .to_uppercase();
    let id = person.id;
    let content = rsx! {
        if let Some(face)=person.profile_face{img{src:thumbnail_url(&face.thumbnail_path),alt:label.clone(),loading:"lazy"}}else{span{class:"person-initials",aria_hidden:"true","{initials}"}}
        div{class:"search-card-caption",strong{class:if named{""}else{"unnamed"},"{label}"}if let Some(count)=person.appearance_count.filter(|v|*v>0){span{{crate::i18n::tr("{0} media", &[("0", format!("{:}", count))])}}}}
    };
    rsx! {article{class:"search-person", "data-person-id":"{id}",aria_label:label.clone(),
        if selectable{button{r#type:"button",class:"search-person-link",role:"checkbox",aria_checked:selected.to_string(),aria_label:label.clone(),onclick:move |_|ontoggle.call(id),{content}}}else{Link{to:Route::PersonDetail{id:id.to_string()},class:"search-person-link",aria_label:label.clone(),{content}}}
        if selectable{span{class:"search-card-favorite",aria_hidden:"true",if selected{"☑"}else{"☐"}}}else if !config.presentation_mode{button{r#type:"button",class:"search-card-favorite",aria_label:if favorite{crate::i18n::t("Remove person from favorites")}else{crate::i18n::t("Add person to favorites")},aria_pressed:favorite.to_string(),disabled:busy(),onclick:move |_|{
            if *busy.peek(){return;}busy.set(true);error.set(None);spawn(async move{match api.person_favorite(id,!favorite).await{Ok(())=>{store.person_favorites.write().insert(id,!favorite);},Err(e)=>error.set(Some(e.message))}busy.set(false);});
        },Icon{kind:IconKind::Heart}}}else if favorite{span{class:"search-card-favorite is-favorite",role:"img",aria_label:crate::i18n::t("Favorite person"),Icon{kind:IconKind::Heart}}}
        if let Some(e)=error(){div{class:"search-card-error",role:"alert",p{"{e}"}button{r#type:"button",aria_label:crate::i18n::t("Dismiss person error"),onclick:move |_|error.set(None),{crate::i18n::t("Dismiss")}}}}
    }}
}
#[component]
pub fn TagResultCard(hit: TagSearchHit, ondelete: EventHandler<i64>) -> Element {
    let TagSearchHit {
        tag,
        media_count,
        person_count,
    } = hit;
    let api = use_context::<ApiClient>();
    let config = use_context::<RuntimeConfig>();
    let store = use_search_store();
    let mut library = use_library_store();
    let mut open = use_signal(|| false);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let id = tag.id;
    let name = tag.name.clone();
    let previews = tag
        .media
        .iter()
        .take(4)
        .map(|m| {
            thumbnail_url(
                m.thumbnail_path
                    .as_deref()
                    .unwrap_or(&format!("{}.jpg", m.id)),
            )
        })
        .chain(
            tag.persons
                .iter()
                .filter_map(|p| p.profile_face.as_ref())
                .take(4)
                .map(|f| thumbnail_url(&f.thumbnail_path)),
        )
        .take(4)
        .collect::<Vec<_>>();
    let preview_count = previews.len();
    rsx! {article{class:"search-tag", "data-tag-id":"{id}",aria_label:name.clone(),
        Link{to:Route::TagDetail{id:id.to_string()},class:"search-tag-link",
            div{class:"tag-collage count-{preview_count}",aria_hidden:"true",if preview_count==0{span{class:"collage-missing",Icon{kind:IconKind::ImageOff}}}for (i,src) in previews.into_iter().enumerate(){CollageImage{key:"{i}",src}}}
            div{class:"tag-caption",strong{"{name}"}span{{crate::i18n::tr("{0} media · {1} people", &[("0", format!("{:}", media_count)), ("1", format!("{:}", person_count))])}}}
        }
        if !config.presentation_mode{button{r#type:"button",class:"search-card-delete",aria_label:crate::i18n::tr("Delete tag {0}", &[("0", name.to_string())]),title:crate::i18n::tr("Delete tag {0}", &[("0", name.to_string())]),onclick:move |_|{error.set(None);open.set(true);},Icon{kind:IconKind::Close}}}
        Dialog{open:open(),title:crate::i18n::t("Delete Tag?"),busy:busy(),onclose:move |_|open.set(false),
            p{{crate::i18n::tr("Permanently delete the tag \"{0}\"? This cannot be undone.", &[("0", name.to_string())])}}
            if let Some(e)=error(){p{role:"alert","{e}"}}
            div{class:"ui-dialog-actions",Button{variant:ButtonVariant::Quiet,disabled:busy(),onclick:move |_|open.set(false),{crate::i18n::t("Cancel")}}Button{variant:ButtonVariant::Danger,loading:busy(),onclick:move |_|{if *busy.peek() || config.presentation_mode{return;}busy.set(true);error.set(None);let store=store.clone();spawn(async move{match api.delete_tag(id).await{Ok(())=>{store.remove_tag(id);library.tag_version+=1;open.set(false);ondelete.call(id);},Err(e)=>error.set(Some(e.message))}busy.set(false);});},{crate::i18n::t("Delete tag")}}}
        }
    }}
}
/// A collage cell keeps its place when its thumbnail fails, so the tag card
/// keeps its proportions (U1).
#[component]
fn CollageImage(src: String) -> Element {
    let mut failed = use_signal(|| false);
    rsx! {if failed(){span{class:"collage-missing",Icon{kind:IconKind::ImageOff}}}else{img{src,alt:"",loading:"lazy",onerror:move |_|failed.set(true)}}}
}
#[component]
pub fn SceneResultCard(
    scene: SceneSearchResult,
    list_key: String,
    #[props(into)] ids: std::rc::Rc<Vec<i64>>,
) -> Element {
    let store = use_library_store();
    let mut navigation = store.navigation;
    let current = use_route::<Route>();
    let nav = use_navigator();
    let id = scene.media_id;
    let target = Route::MediaDetail {
        id: id.to_string(),
        params: RouteQuery(vec![("t".into(), scene.start_time.to_string())]),
    };
    let thumb = thumbnail_url(
        scene
            .scene_thumbnail_path
            .as_deref()
            .or(scene.media_thumbnail_path.as_deref())
            .unwrap_or(&format!("{id}.jpg")),
    );
    rsx! {article{class:"search-scene", "data-scene-id":"{scene.scene_id}",
        a{href:target.to_string(),class:"search-scene-link",aria_label:crate::i18n::tr("Play {0} at {1}", &[("0", scene.media_filename.to_string()), ("1", scene_timestamp(scene.start_time).to_string())]),onclick:move |e|{
            if !e.modifiers().ctrl() && !e.modifiers().meta() && !e.modifiers().shift(){e.prevent_default();navigation.set(MediaNavigation{key:list_key.clone(),ids:ids.as_ref().clone(),return_to:current.to_string()});nav.push(target.clone());}
        },img{src:thumb,alt:crate::i18n::tr("Scene from {0}", &[("0", scene.media_filename.to_string())]),loading:"lazy"}div{class:"search-card-caption",strong{"{scene.media_filename}"}span{"▶ {scene_timestamp(scene.start_time)}"}if let Some(end)=scene.end_time{span{{crate::i18n::tr("to {0}", &[("0", scene_timestamp(end).to_string())])}}}}}
    }}
}
