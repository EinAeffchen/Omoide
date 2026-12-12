use super::{
    DetailContext,
    model::{View, time_label},
};
use crate::{
    api::RequestAbort,
    config::RuntimeConfig,
    library::{preference, save_preference},
    ui::{Button, ButtonVariant, Dialog},
};
use dioxus::prelude::*;
use omoide_types::MediaRead;
use std::rc::Rc;

pub fn original(path: &str) -> String {
    crate::interop::thumbnail_url(path).replacen("/thumbnails/", "/originals/", 1)
}
#[component]
pub fn MediaDisplay(media: MediaRead, converted: bool) -> Element {
    let gif = media.filename.to_lowercase().ends_with(".gif")
        || media.path.to_lowercase().ends_with(".gif");
    let mut lightbox = use_signal(|| false);
    let mut failed = use_signal(|| false);
    let src = original(&media.path);
    rsx! {if media.duration.is_some() && !gif{VideoPlayer{media,converted}}else{
        button{class:"detail-image-button",r#type:"button",aria_label:crate::i18n::t("Open image lightbox"),onclick:move |_|lightbox.set(true),img{class:"detail-image",src:src.clone(),alt:media.filename.clone(),onerror:move |_|failed.set(true)}}
        if failed(){p{role:"alert",{crate::i18n::t("The original image could not be loaded.")}}}
        ImageLightbox{open:lightbox(),src:src.clone(),alt:media.filename.clone(),onclose:move |_|lightbox.set(false)}
    }}
}
#[component]
fn ImageLightbox(open: bool, src: String, alt: String, onclose: EventHandler<()>) -> Element {
    let mut view = use_signal(View::default);
    let mut drag = use_signal(|| None::<(f64, f64, f64, f64)>);
    let mut pinch = use_signal(|| None::<f64>);
    let mut surface = use_signal(|| None::<Rc<MountedData>>);
    use_effect(use_reactive((&open,), move |(open,)| {
        if open {
            view.set(View::default());
            drag.set(None);
        }
    }));
    let current = view();
    rsx! {Dialog{open,title:crate::i18n::t("Image lightbox"),class:"image-lightbox",onclose,onkeydown:move |e:KeyboardEvent|{e.stop_propagation();let mut v=view.write();match e.key(){Key::ArrowLeft|Key::ArrowRight|Key::ArrowUp|Key::ArrowDown=>{e.prevent_default();if v.zoom>1.0{match e.key(){Key::ArrowLeft=>v.x+=40.0,Key::ArrowRight=>v.x-=40.0,Key::ArrowUp=>v.y+=40.0,_=>v.y-=40.0}}},Key::Character(s)=>match s.as_str(){"+"|"="=>v.zoom_at(1.15,0.0,0.0),"-"=>v.zoom_at(0.85,0.0,0.0),"0"=>*v=View::default(),_=>{}},_=>{}}},
        div{class:"lightbox-surface",tabindex:"0",onmounted:move |e|surface.set(Some(e.data())),

            onwheel:move |e|{e.prevent_default();e.stop_propagation();let p=e.client_coordinates();let (x,y)=center(surface.peek().as_deref());view.write().zoom_at(if e.delta().strip_units().y<0.0{1.15}else{0.85},p.x-x,p.y-y);},
            onmousedown:move |e|{if view.peek().zoom>1.0{e.prevent_default();let p=e.client_coordinates();drag.set(Some((p.x,p.y,view.peek().x,view.peek().y)));}},
            onmousemove:move |e|{if let Some((x,y,px,py))=drag(){let p=e.client_coordinates();let mut v=view.write();v.x=px+p.x-x;v.y=py+p.y-y;}},onmouseup:move |_|drag.set(None),onmouseleave:move |_|drag.set(None),ondoubleclick:move |_|view.set(View::default()),
            ontouchstart:move |e|{e.stop_propagation();let touches=e.touches();if touches.len()==2{let a=touches[0].client_coordinates();let b=touches[1].client_coordinates();pinch.set(Some((a.x-b.x).hypot(a.y-b.y)));drag.set(None);}else if let Some(t)=touches.first(){let p=t.client_coordinates();drag.set(Some((p.x,p.y,view.peek().x,view.peek().y)));}},
            ontouchmove:move |e|{e.prevent_default();e.stop_propagation();let touches=e.touches();if touches.len()==2{let a=touches[0].client_coordinates();let b=touches[1].client_coordinates();let distance=(a.x-b.x).hypot(a.y-b.y);if let Some(last)=pinch() && last>0.0{view.write().zoom_at(distance/last,0.0,0.0);}pinch.set(Some(distance));}else if let (Some((x,y,px,py)),Some(t))=(drag(),touches.first()) && view.peek().zoom>1.0{let p=t.client_coordinates();let mut v=view.write();v.x=px+p.x-x;v.y=py+p.y-y;}},ontouchend:move |e|{e.stop_propagation();pinch.set(None);drag.set(None);},
            img{src,alt,draggable:false,style:"transform:translate({current.x}px,{current.y}px) scale({current.zoom});"}
        }
        div{class:"lightbox-controls",Button{variant:ButtonVariant::Secondary,disabled:current.zoom<=1.0,onclick:move |_|view.write().zoom_at(0.85,0.0,0.0),{crate::i18n::t("Zoom out")}}output{aria_label:crate::i18n::t("Zoom level"),"{(current.zoom*100.0).round()}%"}Button{variant:ButtonVariant::Secondary,disabled:current.zoom>=10.0,onclick:move |_|view.write().zoom_at(1.15,0.0,0.0),{crate::i18n::t("Zoom in")}}Button{variant:ButtonVariant::Secondary,onclick:move |_|view.set(View::default()),{crate::i18n::t("Reset zoom")}}}
    }}
}
fn center(data: Option<&MountedData>) -> (f64, f64) {
    #[cfg(target_arch = "wasm32")]
    if let Some(e) = data.and_then(|d| d.downcast::<web_sys::Element>()) {
        let r = e.get_bounding_client_rect();
        return (r.x() + r.width() / 2.0, r.y() + r.height() / 2.0);
    }
    let _ = data;
    (0.0, 0.0)
}

#[component]
fn VideoPlayer(media: MediaRead, converted: bool) -> Element {
    let ctx = use_context::<DetailContext>();
    let config = use_context::<RuntimeConfig>();
    let mut position = ctx.position;
    let duration = media.duration.unwrap_or(0.0).max(0.0);
    let initial = ctx.seek.peek().0.clamp(0.0, duration);
    let mut started = use_signal(|| initial > 0.0);
    let mut streaming = use_signal(|| false);
    let mut offset = use_signal(|| 0.0);
    let mut stream_revision = use_signal(|| 0_u64);
    let mut failed = use_signal(|| false);
    let mut buffering = use_signal(|| false);
    let mut playing = use_signal(|| false);
    let mut mounted = use_signal(|| None::<Rc<MountedData>>);
    let mut volume = use_signal(|| {
        preference("smol.video.volume")
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|v| v.is_finite())
            .unwrap_or(1.0)
            .clamp(0.0, 1.0)
    });
    let mut muted = use_signal(|| false);
    let cues = use_resource(move || async move {
        let abort = RequestAbort::new();
        #[cfg(target_arch = "wasm32")]
        {
            let response =
                gloo_net::http::Request::get(&format!("/api/media/{}/scenes.vtt", ctx.id))
                    .abort_signal(abort.signal().as_ref())
                    .send()
                    .await
                    .ok()?;
            if !response.ok() {
                return None;
            }
            Some(super::model::parse_vtt(&response.text().await.ok()?))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = abort;
            None::<Vec<super::model::Cue>>
        }
    });
    let mut hover = use_signal(|| None::<f64>);
    let fallback = use_callback(move |_| {
        buffering.set(false);
        if config.video_convert_on_the_fly && !streaming() {
            offset.set(position.peek().clamp(0.0, (duration - 0.5).max(0.0)));
            streaming.set(true);
            failed.set(false);
            started.set(true);
        } else {
            failed.set(true);
        }
    });
    let seek_to = use_callback(move |time: f64| {
        let target = time.clamp(0.0, (duration - 0.05).max(0.0));
        position.set(target);
        started.set(true);
        if streaming() {
            offset.set(target.min((duration - 0.5).max(0.0)));
            stream_revision += 1;
            buffering.set(true);
        } else if let Some(data) = mounted.peek().as_ref() {
            set_position(data, target);
        }
    });
    let mut last_seq = use_signal(|| ctx.seek.peek().1);
    use_effect(move || {
        let (time, seq) = (ctx.seek)();
        if seq != *last_seq.peek() {
            last_seq.set(seq);
            seek_to.call(time);
        }
    });
    let native_src = if converted {
        format!("/api/media/{}/converted", media.id)
    } else {
        original(&media.path)
    };
    let src = if streaming() {
        format!("/api/media/{}/stream?start={:.2}", media.id, offset())
    } else {
        native_src
    };
    let poster = crate::interop::thumbnail_url(
        media
            .thumbnail_path
            .as_deref()
            .unwrap_or(&format!("{}.jpg", media.id)),
    );
    let shown = position();
    let current_cue = hover().and_then(|time| {
        cues()
            .flatten()
            .and_then(|c| c.into_iter().find(|c| time >= c.start && time < c.end))
    });
    rsx! {div{class:"detail-video",aria_label:crate::i18n::t("Video player"),
        if !started(){button{class:"video-poster",aria_label:crate::i18n::t("Play video"),onclick:move |_|{started.set(true);buffering.set(true);},img{src:poster.clone(),alt:media.filename.clone()}span{{crate::i18n::t("▶ Play video")}}}}
        if started(){for key in [format!("{}:{}",src,stream_revision())]{video{key:"{key}",class:"detail-video-element",src:src.clone(),poster:poster.clone(),controls:!streaming(),autoplay:true,playsinline:true,preload:"metadata",
            onmounted:move |e|{set_volume(&e.data(),volume(),muted());mounted.set(Some(e.data()));},
            onloadedmetadata:move |_|{if let Some(data)=mounted.peek().as_ref(){if !streaming(){set_position(data,position.peek().max(initial));}
                if video_width(data)==0.0{fallback.call(());}}},
            onerror:move |_|fallback.call(()),onwaiting:move |_|buffering.set(true),onplaying:move |_|{buffering.set(false);playing.set(true);failed.set(false);},onpause:move |_|playing.set(false),onended:move |_|playing.set(false),
            ontimeupdate:move |_|{if let Some(data)=mounted.peek().as_ref(){position.set((media_time(data)+if streaming(){offset()}else{0.0}).min(duration));}},
            onvolumechange:move |_|{if let Some(data)=mounted.peek().as_ref() && let Some((v,m))=media_volume(data){volume.set(v);muted.set(m);save_preference("smol.video.volume",&v.to_string());}}
        }}}
        if buffering() && !failed(){p{class:"video-status",role:"status",if streaming(){{crate::i18n::t("Converting…")}}else{{crate::i18n::t("Loading video…")}}}}
        if failed(){div{class:"video-error",role:"alert",p{if streaming(){{crate::i18n::t("The converted stream could not be played.")}}else{{crate::i18n::t("This format cannot be played in the browser.")}}}Button{onclick:move |_|{stream_revision+=1;failed.set(false);buffering.set(true);offset.set(position.peek().min((duration-0.5).max(0.0)));streaming.set(true);started.set(true);},if streaming(){{crate::i18n::t("Retry converted stream")}}else{{crate::i18n::t("Play converted version")}}}p{{crate::i18n::t("Conversion during playback keeps the original file.")}}}}
        div{class:"video-controls",Button{variant:ButtonVariant::Secondary,onclick:move |_|{if !started(){started.set(true);}else if let Some(data)=mounted.peek().as_ref(){toggle_play(data);}},if playing(){{crate::i18n::t("Pause")}}else{{crate::i18n::t("Play")}}}
            output{aria_label:crate::i18n::t("Playback time"),"{time_label(shown)} / {time_label(duration)}"}
            label{class:"video-position",{crate::i18n::t("Position")} input{r#type:"range",min:"0",max:duration.max(1.0),step:"0.1",value:shown,onchange:move |e|{if let Ok(t)=e.value().parse(){seek_to.call(t);}},onmousemove:move |e|{let p=e.element_coordinates();let width=range_width();if width>0.0{hover.set(Some((p.x/width).clamp(0.0,1.0)*duration));}},onmouseleave:move |_|hover.set(None)}}
            Button{variant:ButtonVariant::Secondary,onclick:move |_|{muted.set(!muted());if let Some(data)=mounted.peek().as_ref(){set_volume(data,volume(),muted());}},if muted(){{crate::i18n::t("Unmute")}}else{{crate::i18n::t("Mute")}}}
            label{{crate::i18n::t("Volume")} input{r#type:"range",min:"0",max:"1",step:"0.05",value:if muted(){0.0}else{volume()},oninput:move |e|{if let Ok(v)=e.value().parse::<f64>() && v.is_finite(){let v=v.clamp(0.0,1.0);volume.set(v);muted.set(false);save_preference("smol.video.volume",&v.to_string());if let Some(data)=mounted.peek().as_ref(){set_volume(data,v,false);}}}}}
            Button{variant:ButtonVariant::Secondary,onclick:move |_|{if let Some(data)=mounted.peek().as_ref(){fullscreen(data);}},{crate::i18n::t("Fullscreen")}}
        }
        if let Some(cue)=current_cue{div{class:"video-hover-preview",img{src:cue.url,alt:crate::i18n::t("Scene preview")}span{"{time_label(cue.start)}"}}}
        if streaming(){p{class:"library-muted",{crate::i18n::t("Converted on the fly — seeking restarts conversion at the chosen position.")}}}
    }}
}

#[cfg(target_arch = "wasm32")]
fn video(data: &MountedData) -> Option<&web_sys::HtmlVideoElement> {
    use wasm_bindgen::JsCast;
    data.downcast::<web_sys::Element>()?
        .dyn_ref::<web_sys::HtmlVideoElement>()
}
fn set_position(data: &MountedData, time: f64) {
    #[cfg(target_arch = "wasm32")]
    if let Some(v) = video(data) {
        v.set_current_time(time);
    }
    let _ = (data, time);
}
fn set_volume(data: &MountedData, volume: f64, muted: bool) {
    #[cfg(target_arch = "wasm32")]
    if let Some(v) = video(data) {
        v.set_volume(volume);
        v.set_muted(muted);
    }
    let _ = (data, volume, muted);
}
fn video_width(data: &MountedData) -> f64 {
    #[cfg(target_arch = "wasm32")]
    if let Some(v) = video(data) {
        return v.video_width() as f64;
    }
    let _ = data;
    1.0
}
fn media_time(data: &MountedData) -> f64 {
    #[cfg(target_arch = "wasm32")]
    if let Some(v) = video(data) {
        return v.current_time();
    }
    let _ = data;
    0.0
}
fn media_volume(data: &MountedData) -> Option<(f64, bool)> {
    #[cfg(target_arch = "wasm32")]
    if let Some(v) = video(data) {
        return Some((v.volume(), v.muted()));
    }
    let _ = data;
    None
}
fn toggle_play(data: &MountedData) {
    #[cfg(target_arch = "wasm32")]
    if let Some(v) = video(data) {
        if v.paused() {
            let _ = v.play();
        } else {
            let _ = v.pause();
        }
    }
    let _ = data;
}
fn fullscreen(data: &MountedData) {
    #[cfg(target_arch = "wasm32")]
    if let Some(v) = video(data)
        && let Ok(Some(container)) = v.closest(".detail-video")
    {
        let _ = container.request_fullscreen();
    }
    let _ = data;
}
fn range_width() -> f64 {
    #[cfg(target_arch = "wasm32")]
    if let Some(e) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.query_selector(".video-position input").ok().flatten())
    {
        return e.get_bounding_client_rect().width();
    }
    0.0
}
