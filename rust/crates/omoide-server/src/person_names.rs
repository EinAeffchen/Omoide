//! `app/api/search.py`'s in-memory person name cache: `(id, name)` pairs of
//! the named persons, one case-insensitive alternation of every name
//! (longest first, so "John Smith" beats "John"), rebuilt from the DB at
//! most once per [`TTL`].

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use omoide_ml::clip::text::join_py_split;
use regex::{Regex, RegexBuilder};
use sqlx::SqliteConnection;

/// `_PERSON_CACHE_TTL`.
pub const TTL: Duration = Duration::from_secs(60);

#[derive(Debug)]
pub struct PersonNameCache {
    /// lowercase name → person id (a later entry of the same lowercase name
    /// wins, like the dict comprehension)
    name_to_id: HashMap<String, i64>,
    pattern: Option<Regex>,
    loaded_at: Instant,
}

/// The cache slot `AppState` holds (`_person_cache`).
#[derive(Debug, Default)]
pub struct PersonNames(Mutex<Option<Arc<PersonNameCache>>>);

impl PersonNames {
    /// `_get_person_cache`: the cached names, rebuilt when missing or older
    /// than [`TTL`].
    pub async fn get(&self, c: &mut SqliteConnection) -> sqlx::Result<Arc<PersonNameCache>> {
        if let Some(cache) = self.lock().as_ref()
            && cache.loaded_at.elapsed() <= TTL
        {
            return Ok(Arc::clone(cache));
        }
        let cache = Arc::new(build(c).await?);
        *self.lock() = Some(Arc::clone(&cache));
        Ok(cache)
    }

    /// `invalidate_person_name_cache`: persons were created, renamed or
    /// deleted (Python never calls it, §16 F149), or the profile changed.
    pub fn invalidate(&self) {
        *self.lock() = None;
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Arc<PersonNameCache>>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// `_build_person_cache`.
async fn build(c: &mut SqliteConnection) -> sqlx::Result<PersonNameCache> {
    let rows: Vec<(i64, String)> =
        sqlx::query_as("SELECT id, name FROM person WHERE name IS NOT NULL AND TRIM(name) != ''")
            .fetch_all(c)
            .await?;
    Ok(PersonNameCache::new(rows))
}

impl PersonNameCache {
    pub fn new(mut entries: Vec<(i64, String)>) -> PersonNameCache {
        // `sorted(..., key=len, reverse=True)`: stable, by code points
        entries.sort_by_key(|(_, name)| std::cmp::Reverse(name.chars().count()));
        let name_to_id = entries
            .iter()
            .map(|(id, name)| (name.to_lowercase(), *id))
            .collect();
        let pattern = if entries.is_empty() {
            None
        } else {
            let names: Vec<String> = entries.iter().map(|(_, n)| regex::escape(n)).collect();
            RegexBuilder::new(&format!(r"\b(?:{})\b", names.join("|")))
                .case_insensitive(true)
                .size_limit(1 << 30)
                .dfa_size_limit(1 << 28)
                .build()
                .map_err(|e| tracing::error!("Person name pattern failed to compile: {e}"))
                .ok()
        };
        PersonNameCache {
            name_to_id,
            pattern,
            loaded_at: Instant::now(),
        }
    }

    /// `_match_persons`: the matched person ids in order of appearance
    /// (once each) and the query with the names removed and its whitespace
    /// collapsed; the query unchanged when nothing matches.
    pub fn match_persons(&self, query: &str) -> (Vec<i64>, String) {
        let Some(pattern) = &self.pattern else {
            return (Vec::new(), query.to_string());
        };
        let matches: Vec<regex::Match> = pattern.find_iter(query).collect();
        if matches.is_empty() {
            return (Vec::new(), query.to_string());
        }
        let mut ids = Vec::new();
        for m in &matches {
            if let Some(&id) = self.name_to_id.get(&m.as_str().to_lowercase())
                && !ids.contains(&id)
            {
                ids.push(id);
            }
        }
        let mut cleaned = query.to_string();
        for m in matches.iter().rev() {
            cleaned.replace_range(m.range(), "");
        }
        (ids, join_py_split(&cleaned))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cache(names: &[(i64, &str)]) -> PersonNameCache {
        PersonNameCache::new(names.iter().map(|(i, n)| (*i, n.to_string())).collect())
    }

    #[test]
    fn longest_name_wins_and_text_is_cleaned() {
        let c = cache(&[(1, "John"), (2, "John Smith"), (3, "Anna")]);
        assert_eq!(
            c.match_persons("john smith and  ANNA at the beach"),
            (vec![2, 3], "and at the beach".to_string())
        );
        assert_eq!(c.match_persons("Johnny  x"), (vec![], "Johnny  x".into()));
        assert_eq!(c.match_persons("Anna anna"), (vec![3], String::new()));
    }

    #[test]
    fn names_are_escaped_and_empty_cache_matches_nothing() {
        let c = cache(&[(7, "A.B (x)")]);
        assert_eq!(c.match_persons("hi A.B (x)").0, Vec::<i64>::new()); // `\b` after `)`
        assert_eq!(c.match_persons("AxB").0, Vec::<i64>::new());
        let c = cache(&[]);
        assert_eq!(c.match_persons(" x "), (vec![], " x ".into()));
    }
}
