use crate::interop::demo::InteropDemo;
use crate::shell::Layout;
use crate::ui::demo::UiDemo;
use dioxus::prelude::*;
use std::fmt;

/// Retain all query keys, including repeats, for search and place bookmarks.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RouteQuery(pub Vec<(String, String)>);
impl RouteQuery {
    pub fn get(&self, key: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }
    pub fn updated(&self, updates: &[(&str, Option<String>)]) -> Self {
        let mut pairs = self.0.clone();
        for (key, value) in updates {
            pairs.retain(|(k, _)| k != key);
            if let Some(value) = value {
                pairs.push(((*key).into(), value.clone()));
            }
        }
        Self(pairs)
    }
}

impl From<&str> for RouteQuery {
    fn from(value: &str) -> Self {
        Self(
            form_urlencoded::parse(value.as_bytes())
                .into_owned()
                .collect(),
        )
    }
}
impl fmt::Display for RouteQuery {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(
            &form_urlencoded::Serializer::new(String::new())
                .extend_pairs(&self.0)
                .finish(),
        )
    }
}

// Dioxus 0.7.10's derived FromStr percent-decodes the entire query before
// splitting keys, turning %26 into a separator. Keep the generated path
// matching/rendering, but parse the original query separately in Route.
macro_rules! routes {
    ($($path:literal => $name:ident { $($field:ident: $ty:ty),* }),* $(,)?) => {
        #[derive(Clone, Debug, PartialEq)]
        pub enum Route { $($name { $($field: $ty),* }),* }

        impl From<Route> for PathRoute {
            fn from(route: Route) -> Self {
                match route { $(Route::$name { $($field),* } => Self::$name { $($field),* }),* }
            }
        }
        impl From<PathRoute> for Route {
            fn from(route: PathRoute) -> Self {
                match route { $(PathRoute::$name { $($field),* } => Self::$name { $($field),* }),* }
            }
        }
    };
}

// Keep the derive outside macro_rules: Dioxus's proc macro creates bindings
// using call-site spans, which cannot refer to fields emitted by macro_rules.
#[doc(hidden)]
#[derive(Clone, Debug, PartialEq, Routable)]
#[rustfmt::skip]
pub enum PathRoute {
    #[layout(Layout)]
    #[route("/?:..params")] Home { params: RouteQuery },
    #[route("/_ui")] UiDemo {},
    #[route("/_interop")] InteropDemo {},
    #[route("/searchresults?:..params")] Search { params: RouteQuery },
    #[route("/medium/:id?:..params")] MediaDetail { id: String, params: RouteQuery },
    #[route("/images?:..params")] Images { params: RouteQuery },
    #[route("/videos?:..params")] Videos { params: RouteQuery },
    #[route("/favorites?:..params")] Favorites { params: RouteQuery },
    #[route("/people")] People {},
    #[route("/person/:id")] PersonDetail { id: String },
    #[route("/tags")] Tags {},
    #[route("/tag/:id")] TagDetail { id: String },
    #[route("/map?:..params")] Map { params: RouteQuery },
    #[route("/geotagger?:..params")] MapEditor { params: RouteQuery },
    #[route("/orphanfaces")] OrphanFaces {},
    #[route("/highlights")] Highlights {},
    #[route("/statistics")] Statistics {},
    #[route("/albums")] Albums {},
    #[route("/album/:id")] AlbumDetail { id: String },
    #[route("/events")] Events {},
    #[route("/event/:id")] EventDetail { id: String },
    #[route("/places")] Places {},
    #[route("/places/media?:..params")] PlaceMedia { params: RouteQuery },
    #[route("/blur")] Blurry {},
    #[route("/duplicates")] Duplicates {},
    #[route("/configuration")] Configuration {},
    #[route("/missing")] MissingFiles {},
    #[route("/nopersons")] NoPersons {},
    #[route("/untagged")] Untagged {},
    #[route("/shortvideos")] ShortVideos {},
    #[route("/lowresolution")] LowResolution {},
    #[route("/noexifdate")] NoExifDate {},
    #[route("/broken")] BrokenMedia {},
    #[route("/:..segments")] NotFound { segments: Vec<String> },
}

routes! {
    "/?:..params" => Home { params: RouteQuery },
    "/_ui" => UiDemo {},
    "/_interop" => InteropDemo {},
    "/searchresults?:..params" => Search { params: RouteQuery },
    "/medium/:id?:..params" => MediaDetail { id: String, params: RouteQuery },
    "/images?:..params" => Images { params: RouteQuery },
    "/videos?:..params" => Videos { params: RouteQuery },
    "/favorites?:..params" => Favorites { params: RouteQuery },
    "/people" => People {},
    "/person/:id" => PersonDetail { id: String },
    "/tags" => Tags {},
    "/tag/:id" => TagDetail { id: String },
    "/map?:..params" => Map { params: RouteQuery },
    "/geotagger?:..params" => MapEditor { params: RouteQuery },
    "/orphanfaces" => OrphanFaces {},
    "/highlights" => Highlights {},
    "/statistics" => Statistics {},
    "/albums" => Albums {},
    "/album/:id" => AlbumDetail { id: String },
    "/events" => Events {},
    "/event/:id" => EventDetail { id: String },
    "/places" => Places {},
    "/places/media?:..params" => PlaceMedia { params: RouteQuery },
    "/blur" => Blurry {},
    "/duplicates" => Duplicates {},
    "/configuration" => Configuration {},
    "/missing" => MissingFiles {},
    "/nopersons" => NoPersons {},
    "/untagged" => Untagged {},
    "/shortvideos" => ShortVideos {},
    "/lowresolution" => LowResolution {},
    "/noexifdate" => NoExifDate {},
    "/broken" => BrokenMedia {},
    "/:..segments" => NotFound { segments: Vec<String> },
}

impl std::str::FromStr for Route {
    type Err = <PathRoute as std::str::FromStr>::Err;

    fn from_str(url: &str) -> Result<Self, Self::Err> {
        let url = url.split('#').next().unwrap_or(url);
        let (path, query) = url.split_once('?').unwrap_or((url, ""));
        let mut route = Self::from(path.parse::<PathRoute>()?);
        match &mut route {
            Self::Home { params }
            | Self::Images { params }
            | Self::Videos { params }
            | Self::Favorites { params }
            | Self::Search { params }
            | Self::MediaDetail { params, .. }
            | Self::PlaceMedia { params }
            | Self::Map { params }
            | Self::MapEditor { params } => {
                *params = RouteQuery::from(query);
            }
            _ => {}
        }
        Ok(route)
    }
}

impl fmt::Display for Route {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        PathRoute::from(self.clone()).fmt(f)
    }
}

impl Routable for Route {
    const SITE_MAP: &'static [dioxus::router::routable::SiteMapSegment] = PathRoute::SITE_MAP;
    fn render(&self, level: usize) -> Element {
        PathRoute::from(self.clone()).render(level)
    }
}

impl Route {
    pub fn requires_write(&self) -> bool {
        matches!(
            self,
            Self::MapEditor { .. }
                | Self::OrphanFaces {}
                | Self::Blurry {}
                | Self::Duplicates {}
                | Self::Configuration {}
                | Self::MissingFiles {}
                | Self::NoPersons {}
                | Self::Untagged {}
                | Self::ShortVideos {}
                | Self::LowResolution {}
                | Self::NoExifDate {}
                | Self::BrokenMedia {}
        )
    }

    pub fn nav_path(&self) -> Option<&'static str> {
        match self {
            Self::Home { .. } => Some("/"),
            Self::UiDemo {} => Some("/_ui"),
            Self::InteropDemo {} => Some("/_interop"),
            Self::Images { .. } => Some("/images"),
            Self::Videos { .. } => Some("/videos"),
            Self::Favorites { .. } => Some("/favorites"),
            Self::People {} | Self::PersonDetail { .. } => Some("/people"),
            Self::Tags {} | Self::TagDetail { .. } => Some("/tags"),
            Self::Albums {} | Self::AlbumDetail { .. } => Some("/albums"),
            Self::Events {} | Self::EventDetail { .. } => Some("/events"),
            Self::Places {} | Self::PlaceMedia { .. } => Some("/places"),
            Self::Map { .. } => Some("/map"),
            Self::MapEditor { .. } => Some("/geotagger"),
            Self::OrphanFaces {} => Some("/orphanfaces"),
            Self::NoPersons {} => Some("/nopersons"),
            Self::Highlights {} => Some("/highlights"),
            Self::Statistics {} => Some("/statistics"),
            Self::Configuration {} => Some("/configuration"),
            route if route.requires_write() => Some("/duplicates"),
            _ => None,
        }
    }
}

#[component]
fn PageStub(title: String) -> Element {
    rsx! {
        document::Title { "{title} · Omoide" }
        section { class: "page",
            h1 { "{title}" }
            div { class: "empty-state",
                h2 { "This page is being rebuilt" }
                p { "Your photos and videos are still available in the current Omoide app." }
                Link { to: Route::Home { params: RouteQuery::default() }, "Back to home" }
            }
        }
    }
}

macro_rules! page {
    ($name:ident, $title:literal) => {
        #[component]
        fn $name() -> Element {
            rsx! { PageStub { title: $title } }
        }
    };
}
#[component]
fn Home(params: RouteQuery) -> Element {
    rsx! {crate::library::HomePage{params}}
}
#[component]
fn Images(params: RouteQuery) -> Element {
    rsx! {crate::library::MediaListPage{collection:"images",params}}
}
#[component]
fn Videos(params: RouteQuery) -> Element {
    rsx! {crate::library::MediaListPage{collection:"videos",params}}
}
#[component]
fn Favorites(params: RouteQuery) -> Element {
    rsx! {crate::library::MediaListPage{collection:"favorites",params}}
}
#[component]
fn People() -> Element {
    rsx! {crate::people::PeoplePage{}}
}
#[component]
fn Tags() -> Element {
    rsx! {crate::organize::TagsPage{}}
}
#[component]
fn Map(params: RouteQuery) -> Element {
    rsx! {crate::organize::MapPage{params}}
}
#[component]
fn MapEditor(params: RouteQuery) -> Element {
    rsx! {crate::organize::MapEditorPage{params}}
}
#[component]
fn OrphanFaces() -> Element {
    rsx! {crate::people::OrphanFacesPage{}}
}
#[component]
fn Highlights() -> Element {
    rsx! {crate::organize::HighlightsPage{}}
}
page!(Statistics, "Statistics");
#[component]
fn Albums() -> Element {
    rsx! {crate::organize::AlbumsPage{}}
}
#[component]
fn Events() -> Element {
    rsx! {crate::organize::EventsPage{}}
}
#[component]
fn Places() -> Element {
    rsx! {crate::organize::PlacesPage{}}
}
#[component]
fn Blurry() -> Element {
    rsx! {crate::review::ReviewPage{kind:"blur"}}
}
#[component]
fn Duplicates() -> Element {
    rsx! {crate::review::DuplicatesPage{}}
}
page!(Configuration, "Configuration");
#[component]
fn MissingFiles() -> Element {
    rsx! {crate::review::MissingPage{}}
}
#[component]
fn NoPersons() -> Element {
    rsx! {crate::review::ReviewPage{kind:"nopersons"}}
}
#[component]
fn Untagged() -> Element {
    rsx! {crate::review::ReviewPage{kind:"untagged"}}
}
#[component]
fn ShortVideos() -> Element {
    rsx! {crate::review::ReviewPage{kind:"shortvideos"}}
}
#[component]
fn LowResolution() -> Element {
    rsx! {crate::review::ReviewPage{kind:"lowresolution"}}
}
#[component]
fn NoExifDate() -> Element {
    rsx! {crate::review::ReviewPage{kind:"noexifdate"}}
}
#[component]
fn BrokenMedia() -> Element {
    rsx! {crate::review::BrokenPage{}}
}

#[component]
fn Search(params: RouteQuery) -> Element {
    rsx! { crate::search::SearchResultsPage { params } }
}
#[component]
fn MediaDetail(id: String, params: RouteQuery) -> Element {
    rsx! { crate::detail::MediaDetailPage { id, params } }
}
#[component]
fn PersonDetail(id: String) -> Element {
    rsx! { crate::people::PersonDetailPage{id} }
}
#[component]
fn TagDetail(id: String) -> Element {
    rsx! {crate::organize::TagPage{id}}
}
#[component]
fn AlbumDetail(id: String) -> Element {
    rsx! {crate::organize::AlbumPage{id}}
}
#[component]
fn EventDetail(id: String) -> Element {
    rsx! {crate::organize::EventPage{id}}
}
#[component]
fn PlaceMedia(params: RouteQuery) -> Element {
    rsx! {crate::organize::PlacePage{params}}
}
#[component]
fn NotFound(segments: Vec<String>) -> Element {
    rsx! { section { class: "page empty-state",
        h1 { "Page not found" }
        Link { to: Route::Home { params: RouteQuery::default() }, "Back to home" }
    } }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_react_page_path_resolves_and_details_highlight_the_parent() {
        for path in [
            "/",
            "/searchresults",
            "/medium/42",
            "/images",
            "/map",
            "/geotagger",
            "/tags",
            "/orphanfaces",
            "/videos",
            "/favorites",
            "/people",
            "/person/42",
            "/tag/42",
            "/highlights",
            "/statistics",
            "/albums",
            "/album/42",
            "/events",
            "/event/42",
            "/places",
            "/places/media",
            "/blur",
            "/duplicates",
            "/configuration",
            "/missing",
            "/nopersons",
            "/untagged",
            "/shortvideos",
            "/lowresolution",
            "/noexifdate",
            "/broken",
        ] {
            let route = path.parse::<Route>().unwrap();
            assert!(!matches!(route, Route::NotFound { .. }), "{path}");
        }
        assert_eq!(
            "/person/42".parse::<Route>().unwrap().nav_path(),
            Some("/people")
        );
        assert_eq!(
            "/blur".parse::<Route>().unwrap().nav_path(),
            Some("/duplicates")
        );
    }

    #[test]
    fn bookmarks_keep_unicode_repeated_query_parameters_and_video_time() {
        let route: Route =
            "/searchresults?category=media&query=%E6%97%A5%E6%9C%AC+%26+sea&tag=a&tag=b"
                .parse()
                .unwrap();
        assert_eq!(route.to_string().parse::<Route>().unwrap(), route);
        let Route::Search { params } = route else {
            panic!("search route expected")
        };
        assert_eq!(params.0[1].1, "日本 & sea");
        let percent: Route = "/searchresults?query=%2526%2B100%25".parse().unwrap();
        let Route::Search { params: literal } = percent else {
            panic!("search route expected")
        };
        assert_eq!(literal.0[0].1, "%26+100%");
        assert_eq!(params.0.iter().filter(|(key, _)| key == "tag").count(), 2);
        let route: Route = "/medium/42?t=12.5".parse().unwrap();
        assert_eq!(route.to_string(), "/medium/42?t=12.5");
        let route: Route = "/places/media?country=Japan&city=Tokyo".parse().unwrap();
        assert_eq!(route.nav_path(), Some("/places"));
    }

    #[test]
    fn all_react_write_boundaries_are_kept_on_direct_navigation() {
        for path in [
            "/geotagger",
            "/orphanfaces",
            "/blur",
            "/duplicates",
            "/configuration",
            "/missing",
            "/nopersons",
            "/untagged",
            "/shortvideos",
            "/lowresolution",
            "/noexifdate",
            "/broken",
        ] {
            assert!(path.parse::<Route>().unwrap().requires_write(), "{path}");
        }
        assert!(!"/images".parse::<Route>().unwrap().requires_write());
    }
}
