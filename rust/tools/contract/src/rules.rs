//! `ignore.toml`: what may differ between two runs of the same recordings
//! (ids, timestamps, …), each with its reason.

use serde::Deserialize;

#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Rules {
    #[serde(default, rename = "rule")]
    pub rules: Vec<Rule>,
}

#[derive(Debug, Deserialize, Default, Clone)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    /// Why the values differ (required, shown in the report).
    pub reason: String,
    /// `"METHOD /template"` patterns (`*` matches any text); empty = all.
    #[serde(default)]
    pub routes: Vec<String>,
    /// `rust` / `python`; empty = both.
    #[serde(default)]
    pub targets: Vec<String>,
    /// Recording ids; empty = all matching routes.
    #[serde(default)]
    pub ids: Vec<u64>,
    /// JSON pointers not compared: `*` is one segment, `**` any depth, `""`
    /// the whole body.
    #[serde(default)]
    pub ignore: Vec<String>,
    /// JSON pointers whose recorded → actual values are substituted in the
    /// later requests and expected responses (ids of new rows).
    #[serde(default)]
    pub capture: Vec<String>,
    /// Response headers not compared.
    #[serde(default)]
    pub headers: Vec<String>,
    /// Absolute tolerance for floats.
    pub float_abs: Option<f64>,
    /// The status code may differ too.
    #[serde(default)]
    pub status: bool,
    /// `[from, to]` text replacements applied to the expected response first:
    /// a bug the port fixes (PLAN §16.1), so the rest stays exact.
    #[serde(default)]
    pub expected_replace: Vec<[String; 2]>,
    /// JSON pointers of record timestamps the target sends as UTC with a
    /// `Z` suffix (PLAN §13 Q6): the expected naive values get the `Z`.
    #[serde(default)]
    pub utc_suffix: Vec<String>,
}

/// `*` wildcard match on the whole text.
pub fn glob(pattern: &str, text: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == text;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if !text.starts_with(first) || text.len() < first.len() + last.len() || !text.ends_with(last) {
        return false;
    }
    let mut rest = &text[first.len()..text.len() - last.len()];
    for part in &parts[1..parts.len() - 1] {
        match rest.find(part) {
            Some(i) => rest = &rest[i + part.len()..],
            None => return false,
        }
    }
    true
}

fn segments(pointer: &str) -> Vec<String> {
    if pointer.is_empty() {
        return Vec::new();
    }
    pointer
        .trim_start_matches('/')
        .split('/')
        .map(|s| s.replace("~1", "/").replace("~0", "~"))
        .collect()
}

/// Whether the concrete `path` (segments) is matched by the pattern; a
/// pattern also covers everything below the location it names.
pub fn pointer_matches(pattern: &str, path: &[String]) -> bool {
    fn go(p: &[String], path: &[String]) -> bool {
        match p.split_first() {
            None => true, // prefix: covers the subtree
            Some((head, rest)) if head == "**" => {
                (0..=path.len()).any(|skip| go(rest, &path[skip..]))
            }
            Some((head, rest)) => match path.split_first() {
                Some((seg, tail)) => (head == "*" || head == seg) && go(rest, tail),
                None => false,
            },
        }
    }
    go(&segments(pattern), path)
}

impl Rules {
    /// The rules for one recording.
    pub fn for_call(&self, target: &str, id: u64, method: &str, template: &str) -> Vec<&Rule> {
        let route = format!("{method} {template}");
        self.rules
            .iter()
            .filter(|r| r.routes.is_empty() || r.routes.iter().any(|p| glob(p, &route)))
            .filter(|r| r.ids.is_empty() || r.ids.contains(&id))
            .filter(|r| r.targets.is_empty() || r.targets.iter().any(|t| t == target))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(p: &str) -> Vec<String> {
        segments(p)
    }

    #[test]
    fn timeline_correction_is_limited_to_two_legacy_rust_pages() {
        let rules: Rules = toml::from_str(include_str!("../ignore.toml")).unwrap();
        let correction = rules
            .rules
            .iter()
            .find(|rule| rule.reason.starts_with("Q7/F156"))
            .unwrap();
        assert!(
            correction.capture.is_empty(),
            "a date cursor must not become a global substitution"
        );
        let matching = |target, id, method, route| {
            rules
                .for_call(target, id, method, route)
                .iter()
                .filter(|rule| rule.reason.starts_with("Q7/F156"))
                .count()
        };
        for id in [56, 57] {
            assert_eq!(
                matching("rust", id, "GET", "/api/person/{person_id}/timeline"),
                1
            );
            assert_eq!(
                matching("python", id, "GET", "/api/person/{person_id}/timeline"),
                0
            );
            assert_eq!(
                matching("rust", id, "GET", "/api/person/{person_id}/events"),
                0
            );
        }
        assert_eq!(
            matching("rust", 58, "GET", "/api/person/{person_id}/timeline"),
            0
        );
    }

    #[test]
    fn globs() {
        assert!(glob("*", "GET /api/x"));
        assert!(glob("POST /api/tasks/*", "POST /api/tasks/scan"));
        assert!(!glob("POST /api/tasks/*", "GET /api/tasks/scan"));
        assert!(glob("GET /api/*/stats", "GET /api/duplicates/stats"));
        assert!(glob("GET /api/media/", "GET /api/media/"));
        assert!(!glob("GET /api/media/", "GET /api/media"));
    }

    #[test]
    fn pointers() {
        assert!(pointer_matches("", &path("/a/b")));
        assert!(pointer_matches("/id", &path("/id")));
        assert!(pointer_matches("/items", &path("/items/3/name")));
        assert!(pointer_matches(
            "/items/*/created_at",
            &path("/items/3/created_at")
        ));
        assert!(!pointer_matches(
            "/items/*/created_at",
            &path("/items/3/name")
        ));
        assert!(pointer_matches("/**/created_at", &path("/created_at")));
        assert!(pointer_matches(
            "/**/created_at",
            &path("/a/0/b/created_at")
        ));
        assert!(!pointer_matches("/**/created_at", &path("/a/created")));
        assert!(pointer_matches("/a~1b", &path("/a~1b")));
    }
}
