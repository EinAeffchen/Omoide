use omoide_types::{CursorPage, HomeWidgetSetting, MediaPreview};
use std::collections::HashSet;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MediaListState {
    pub items: Vec<MediaPreview>,
    pub cursor: Option<String>,
    pub initialized: bool,
    pub loading: bool,
    pub error: Option<String>,
    pub generation: u64,
    pub scroll: f64,
}
impl MediaListState {
    pub fn has_more(&self) -> bool {
        !self.initialized || self.cursor.is_some()
    }
    pub fn apply(&mut self, page: CursorPage<MediaPreview>) {
        let mut ids: HashSet<_> = self.items.iter().map(|i| i.id).collect();
        self.items
            .extend(page.items.into_iter().filter(|i| ids.insert(i.id)));
        let stalled =
            self.initialized && page.next_cursor.is_some() && page.next_cursor == self.cursor;
        self.cursor = page.next_cursor;
        self.initialized = true;
        self.loading = false;
        self.error = stalled.then(|| {
            crate::i18n::text(
                "The server repeated a pagination cursor. Refresh this list to continue.",
            )
            .into()
        });
    }
    pub fn reset(&mut self) {
        let generation = self.generation + 1;
        *self = Self {
            generation,
            ..Default::default()
        };
    }
}
pub const WIDGETS: [&str; 6] = [
    "on_this_day",
    "recent_media",
    "favorites_strip",
    "highlights_strip",
    "albums_preview",
    "statistics_snapshot",
];
pub fn merge_widgets(
    saved: &[HomeWidgetSetting],
    legacy: Option<&str>,
    otd: Option<&str>,
) -> Vec<HomeWidgetSetting> {
    let legacy: Vec<HomeWidgetSetting> = legacy
        .and_then(|s| serde_json::from_str::<Vec<serde_json::Value>>(s).ok())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|value| {
            Some(HomeWidgetSetting {
                id: value.get("id")?.as_str()?.into(),
                enabled: value.get("enabled")?.as_bool()?,
            })
        })
        .collect();
    let valid = |v: &HomeWidgetSetting| WIDGETS.contains(&v.id.as_str());
    let source = if saved.iter().any(valid) {
        saved
    } else {
        &legacy
    };
    let mut seen = HashSet::new();
    let mut result: Vec<_> = source
        .iter()
        .filter(|v| valid(v) && seen.insert(v.id.clone()))
        .cloned()
        .collect();
    for id in WIDGETS {
        if seen.insert(id.into()) {
            result.push(HomeWidgetSetting {
                id: id.into(),
                enabled: if id == "on_this_day" {
                    otd.map(|s| s == "true").unwrap_or(true)
                } else {
                    id == "recent_media"
                },
            });
        }
    }
    result
}
pub fn duration_label(value: f64) -> String {
    let seconds = if value.is_finite() {
        value.max(0.0).round() as u64
    } else {
        0
    };
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn paging_deduplicates_ids_retains_cursor_and_detects_stalled_server_pages() {
        fn item(id: i64) -> MediaPreview {
            serde_json::from_value(serde_json::json!({"id":id,"filename":"fixture.jpg","path":"/fixture.jpg","duration":null,"width":600,"height":450,"views":0,"inserted_at":"2026-01-01T00:00:00","created_at":"2025-01-01T00:00:00","thumbnail_path":null,"size":10})).unwrap()
        }
        let mut state = MediaListState::default();
        state.apply(CursorPage {
            items: vec![item(1), item(2)],
            next_cursor: Some("A".into()),
        });
        state.apply(CursorPage {
            items: vec![item(2), item(3)],
            next_cursor: Some("B".into()),
        });
        assert_eq!(
            state.items.iter().map(|i| i.id).collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
        assert_eq!(state.cursor.as_deref(), Some("B"));
        state.apply(CursorPage {
            items: vec![],
            next_cursor: Some("B".into()),
        });
        assert!(state.error.is_some());
        state.reset();
        assert_eq!(state.generation, 1);
        assert!(state.items.is_empty() && state.has_more() && !state.initialized);
    }
    #[test]
    fn widget_config_preserves_order_defaults_and_legacy_without_duplicates() {
        let saved = vec![
            HomeWidgetSetting {
                id: "favorites_strip".into(),
                enabled: true,
            },
            HomeWidgetSetting {
                id: "favorites_strip".into(),
                enabled: false,
            },
        ];
        let result = merge_widgets(&saved, None, Some("false"));
        assert_eq!(result.len(), 6);
        assert_eq!(result[0].id, "favorites_strip");
        assert!(!result[1].enabled);
        let legacy = merge_widgets(
            &[],
            Some(r#"[{"id":"statistics_snapshot","enabled":true}]"#),
            None,
        );
        assert_eq!(legacy[0].id, "statistics_snapshot");
        assert!(legacy[0].enabled);
        assert_eq!(duration_label(119.8), "2:00");
        assert_eq!(duration_label(f64::NAN), "0:00");
    }
}
