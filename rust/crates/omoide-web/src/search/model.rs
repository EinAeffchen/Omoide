use crate::api::search::{SearchCategory, SearchItem, SearchPage};
use omoide_types::PersonRead;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchSpec {
    pub category: SearchCategory,
    pub query: String,
    pub order: String,
    pub image: Option<String>,
}
impl SearchSpec {
    pub fn key(&self) -> String {
        serde_json::to_string(self).expect("serializable search")
    }
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SearchState {
    pub items: Vec<SearchItem>,
    pub persons: Vec<PersonRead>,
    pub cursor: Option<String>,
    pub initialized: bool,
    pub loading: bool,
    pub error: Option<String>,
    pub generation: u64,
    pub scroll: f64,
    pub revision: u64,
    pub filter: String,
}
impl SearchState {
    pub fn reset(&mut self) {
        *self = Self {
            generation: self.generation + 1,
            filter: self.filter.clone(),
            ..Default::default()
        };
    }
    pub fn apply(&mut self, page: SearchPage) {
        if !self.initialized {
            self.persons = page.persons;
        }
        let mut seen = self
            .items
            .iter()
            .map(SearchItem::id)
            .collect::<HashSet<_>>();
        self.items
            .extend(page.items.into_iter().filter(|v| seen.insert(v.id())));
        let stalled =
            self.initialized && page.next_cursor.is_some() && page.next_cursor == self.cursor;
        self.cursor = page.next_cursor;
        self.initialized = true;
        self.loading = false;
        self.error = stalled.then(|| {
            crate::i18n::text(
                "The server repeated a search cursor. Refresh the results to continue.",
            )
            .into()
        });
    }
    pub fn has_more(&self) -> bool {
        !self.initialized || self.cursor.is_some()
    }
}
pub fn scene_timestamp(seconds: f64) -> String {
    let s = if seconds.is_finite() {
        seconds.max(0.0).floor() as u64
    } else {
        0
    };
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn scene(id: i64) -> SearchItem {
        SearchItem::Scene(omoide_types::SceneSearchResult {
            scene_id: id,
            media_id: 7,
            media_filename: "clip.mp4".into(),
            media_thumbnail_path: None,
            scene_thumbnail_path: None,
            start_time: id as f64,
            end_time: None,
            distance: 0.1,
        })
    }
    #[test]
    fn search_pages_keep_first_page_people_and_distinct_scenes_from_one_video() {
        let person = PersonRead {
            id: 1,
            name: Some("Aki".into()),
            profile_face: None,
            appearance_count: Some(2),
            is_favorite: false,
        };
        let mut state = SearchState::default();
        state.apply(SearchPage {
            items: vec![scene(1), scene(2)],
            persons: vec![person.clone()],
            next_cursor: Some("A".into()),
        });
        state.apply(SearchPage {
            items: vec![scene(2), scene(3)],
            next_cursor: Some("B".into()),
            ..Default::default()
        });
        assert_eq!(state.items.len(), 3);
        assert_eq!(state.persons, vec![person]);
        state.apply(SearchPage {
            next_cursor: Some("B".into()),
            ..Default::default()
        });
        assert!(state.error.is_some());
        state.filter = "video".into();
        state.reset();
        assert_eq!(state.generation, 1);
        assert_eq!(state.filter, "video");
        assert!(state.has_more());
    }
    #[test]
    fn search_specs_and_scene_times_keep_bookmark_meanings() {
        assert_eq!(
            SearchCategory::parse(Some("unknown")),
            SearchCategory::Media
        );
        assert_eq!(scene_timestamp(3661.9), "1:01:01");
        assert_eq!(scene_timestamp(f64::NAN), "0:00");
        let a = SearchSpec {
            query: "旅行 & #100%".into(),
            ..Default::default()
        };
        let mut b = a.clone();
        b.order = "date".into();
        assert_ne!(a.key(), b.key());
    }
}
