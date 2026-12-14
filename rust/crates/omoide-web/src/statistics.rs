use crate::{
    api::Query,
    config::RuntimeConfig,
    data::use_read,
    routes::{Route, RouteQuery},
    ui::{Button, ButtonVariant},
};
use dioxus::prelude::*;
use omoide_types::LibraryStats;

#[derive(Clone, PartialEq)]
struct TopRow {
    label: String,
    count: i64,
    to: Route,
}
#[component]
fn TopList(title: String, rows: Vec<TopRow>) -> Element {
    let max = rows.iter().map(|v| v.count).max().unwrap_or(1).max(1) as f64;
    rsx! {section{class:"stats-panel top-list",h2{"{title}"}if rows.is_empty(){p{{crate::i18n::t("No data yet.")}}}for row in rows{Link{to:row.to,class:"stats-top-row",div{span{"{row.label}"}strong{"{row.count}"}}div{class:"stats-track",span{class:"stats-images",style:format!("width:{}%",row.count.max(0) as f64/max*100.)}}}}}}
}
#[component]
pub fn StatisticsPage() -> Element {
    let config = use_context::<RuntimeConfig>();
    let mut data = use_read::<LibraryStats>("/api/stats".into(), Query::default(), 0);
    rsx! {document::Title{{crate::i18n::t("Statistics · Omoide")}}section{class:"page statistics-page",h1{{crate::i18n::t("Library statistics")}}
        if data.pending(){p{role:"status",{crate::i18n::t("Loading statistics…")}}}
        if let Some(Err(e))=data(){p{role:"alert","{e}"}Button{variant:ButtonVariant::Secondary,onclick:move |_|data.restart(),{crate::i18n::t("Retry statistics")}}}
        if let Some(Ok(stats))=data(){
            div{class:"stats-totals",for (label,value) in [(crate::i18n::text("Media"),stats.totals.library_media.to_string()),(crate::i18n::text("Images"),stats.totals.library_images.to_string()),(crate::i18n::text("Videos"),stats.totals.library_videos.to_string()),(crate::i18n::text("Video runtime"),if stats.totals.video_seconds>=3600.{format!("{:.1} h",stats.totals.video_seconds/3600.)}else{format!("{:.0} min",stats.totals.video_seconds/60.)}),(crate::i18n::text("Storage"),crate::review::bytes(stats.totals.size_bytes)),(crate::i18n::text("With location"),stats.totals.with_gps.to_string()),(crate::i18n::text("People"),stats.totals.persons.to_string()),(crate::i18n::text("Favorites"),stats.totals.favorites.to_string())]{article{class:"stat-total",strong{"{value}"}span{"{label}"}}}}
            // F169: the tiles count what the galleries show; say what else is stored.
            if stats.totals.broken_media>0 || stats.totals.missing_media>0{p{class:"stats-note",span{{crate::i18n::tr("{0} files are stored: {1} unreadable ones are hidden from the library and {2} missing ones are still shown.", &[("0", stats.totals.media.to_string()), ("1", stats.totals.broken_media.to_string()), ("2", stats.totals.missing_media.to_string())])}}
                if stats.totals.broken_media>0{Link{to:Route::BrokenMedia{},{crate::i18n::t("Broken media")}}}
                if stats.totals.missing_media>0{Link{to:Route::MissingFiles{},{crate::i18n::t("Missing files")}}}}}
            section{class:"stats-panel",h2{{crate::i18n::t("Media per year")}}p{class:"stats-legend",span{class:"image-key",{crate::i18n::t("Images")}}span{class:"video-key",{crate::i18n::t("Videos")}}}
                if stats.per_year.is_empty(){p{{crate::i18n::t("No data yet.")}}}
                div{class:"stats-year-chart",role:"img",aria_label:crate::i18n::t("Media per year, split into images and videos"),for year in &stats.per_year{div{class:"stats-year",title:crate::i18n::tr("{0}: {1} images, {2} videos", &[("0", format!("{:}", year.year)), ("1", format!("{:}", year.images)), ("2", format!("{:}", year.videos))]),span{"{year.images+year.videos}"}div{class:"stats-stack",style:format!("height:{}px",(year.images+year.videos).max(0) as f64/stats.per_year.iter().map(|v|v.images+v.videos).max().unwrap_or(1).max(1) as f64*160.),div{class:"stats-videos",style:format!("height:{}%",year.videos.max(0) as f64/(year.images+year.videos).max(1) as f64*100.)}div{class:"stats-images",style:format!("height:{}%",year.images.max(0) as f64/(year.images+year.videos).max(1) as f64*100.)}}span{"{year.year}"}}}}
            }
            section{class:"stats-panel",h2{{crate::i18n::t("Media per month")}}if stats.per_month.is_empty(){p{{crate::i18n::t("No data yet.")}}}div{class:"stats-month-chart",role:"img",aria_label:crate::i18n::t("Media per month"),for month in &stats.per_month{div{class:"stats-month",title:crate::i18n::tr("{0}: {1} items", &[("0", month.month.to_string()), ("1", format!("{:}", month.count))]),span{"{month.count}"}div{class:"stats-images",style:format!("height:{}px",month.count.max(0) as f64/stats.per_month.iter().map(|v|v.count).max().unwrap_or(1).max(1) as f64*140.)}span{"{month.month}"}}}}}
            div{class:"stats-top-lists",TopList{title:crate::i18n::t("Top cameras"),rows:stats.cameras.into_iter().map(|camera|{let label=format!("{} {}",camera.make.as_deref().unwrap_or_default(),camera.model.as_deref().unwrap_or_default()).trim().to_owned();TopRow{label:if label.is_empty(){crate::i18n::t("Unknown camera")}else{label},count:camera.count,to:Route::Home{params:RouteQuery(vec![("cam_make".into(),camera.make.unwrap_or_default()),("cam_model".into(),camera.model.unwrap_or_default())])}}}).collect()}
                TopList{title:crate::i18n::t("Top tags"),rows:stats.top_tags.into_iter().map(|tag|TopRow{label:tag.name,count:tag.count,to:Route::TagDetail{id:tag.id.to_string()}}).collect()}
                if config.enable_people{TopList{title:crate::i18n::t("Top people"),rows:stats.top_people.into_iter().map(|person|TopRow{label:person.name.filter(|n|!n.is_empty()).unwrap_or_else(||crate::i18n::tr("Person {0}", &[("0", format!("{:}", person.id))])),count:person.count,to:Route::PersonDetail{id:person.id.to_string()}}).collect()}}
            }
        }
    }}
}
