//! `app/services/releases.py`: the latest GitHub release of a repository,
//! cached per repository, compared with the running version the way
//! `packaging.version` orders PEP 440 versions.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use chrono::{DateTime, Timelike, Utc};
use regex::Regex;
use serde_json::{Map, Value, json};

/// `ReleaseInfo`.
#[derive(Debug, Clone, Default)]
struct Release {
    tag_name: Option<String>,
    name: Option<String>,
    html_url: Option<String>,
    published_at: Option<String>,
}

struct Cached {
    fetched_at: DateTime<Utc>,
    release: Option<Release>,
    error: Option<String>,
}

static CACHE: LazyLock<Mutex<HashMap<String, Cached>>> = LazyLock::new(Default::default);

/// `_normalize_version`: stripped, one leading `v`/`V` dropped; `None` for
/// an empty value.
fn normalize_version(raw: Option<&str>) -> Option<String> {
    let value = raw.filter(|r| !r.is_empty())?.trim();
    Some(value.strip_prefix(['v', 'V']).unwrap_or(value).to_owned())
}

/// `_fetch_latest_release`, with Python's error texts for the exceptions
/// `get_latest_release_info` reports (`HTTPError`, `URLError`,
/// `TimeoutError`, anything else).
fn fetch_latest_release(repo: &str, timeout: f64) -> Result<Release, String> {
    let url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let timeout = Duration::try_from_secs_f64(timeout).unwrap_or(Duration::from_secs(5));
    let client = omoide_ml::download::http_client_with_socket_timeout(timeout)
        .map_err(|e| format!("Unexpected error: {e}"))?;
    let response = client
        .get(&url)
        .header("User-Agent", "omoide-update-check/1.0")
        .header("Accept", "application/vnd.github+json")
        .send()
        .map_err(|e| {
            if e.is_timeout() {
                "TimeoutError: timed out".to_owned()
            } else {
                format!("URLError: <urlopen error {e}>")
            }
        })?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!(
            "HTTPError: HTTP Error {}: {}",
            status.as_u16(),
            status.canonical_reason().unwrap_or("")
        ));
    }
    let payload = response.bytes().map_err(|e| {
        if e.is_timeout() {
            "TimeoutError: timed out".to_owned()
        } else {
            format!("URLError: <urlopen error {e}>")
        }
    })?;
    let data: Value =
        serde_json::from_slice(&payload).map_err(|e| format!("Unexpected error: {e}"))?;
    let Value::Object(data) = data else {
        return Err("Unexpected error: the release is not a JSON object".into());
    };
    let field = |k: &str| data.get(k).and_then(Value::as_str).map(str::to_owned);
    Ok(Release {
        tag_name: field("tag_name"),
        name: field("name"),
        html_url: field("html_url"),
        published_at: field("published_at"),
    })
}

/// `datetime.isoformat()` of an aware UTC time (microseconds only when
/// non-zero).
fn iso_utc(t: DateTime<Utc>) -> String {
    if t.nanosecond() / 1000 == 0 {
        t.format("%Y-%m-%dT%H:%M:%S+00:00").to_string()
    } else {
        t.format("%Y-%m-%dT%H:%M:%S%.6f+00:00").to_string()
    }
}

/// `get_latest_release_info(repo, current_version, cache_minutes,
/// timeout)`; blocking (it may fetch).
pub fn get_latest_release_info(
    repo: &str,
    current_version: &str,
    cache_minutes: i64,
    timeout: f64,
) -> Value {
    let now = Utc::now();
    let key = repo.trim().to_lowercase();
    let (release, error) = {
        let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        match cache.get(&key) {
            Some(c) if now - c.fetched_at < chrono::Duration::minutes(cache_minutes) => {
                (c.release.clone(), c.error.clone())
            }
            _ => {
                let (release, error) = match fetch_latest_release(repo, timeout) {
                    Ok(r) => (Some(r), None),
                    Err(e) => (None, Some(e)),
                };
                cache.insert(
                    key,
                    Cached {
                        fetched_at: now,
                        release: release.clone(),
                        error: error.clone(),
                    },
                );
                (release, error)
            }
        }
    };

    let r = release.unwrap_or_default();
    let latest_tag = r.tag_name.clone();
    // Python's `or`: an empty normalized value falls through.
    let latest_version = normalize_version(latest_tag.as_deref())
        .filter(|v| !v.is_empty())
        .or_else(|| normalize_version(r.name.as_deref()));
    let current = normalize_version(Some(current_version))
        .filter(|v| !v.is_empty())
        .unwrap_or(current_version.to_owned());
    let mut update_available = false;
    let mut comparison_error = None;
    if let Some(latest) = latest_version.as_deref().filter(|l| !l.is_empty()) {
        match (Pep440::parse(latest), Pep440::parse(&current)) {
            (Ok(a), Ok(b)) => update_available = a.cmp(&b) == Ordering::Greater,
            (Err(bad), _) | (_, Err(bad)) => {
                comparison_error = Some(format!("version-compare-error: Invalid version: '{bad}'"));
                update_available = latest != current;
            }
        }
    }

    let mut out = Map::new();
    out.insert("update_check_enabled".into(), json!(true));
    out.insert("repo".into(), json!(repo));
    out.insert("current_version".into(), json!(current_version));
    out.insert("latest_tag".into(), json!(latest_tag));
    out.insert("latest_version".into(), json!(latest_version));
    out.insert("update_available".into(), json!(update_available));
    out.insert("release_url".into(), json!(r.html_url));
    out.insert("published_at".into(), json!(r.published_at));
    out.insert("checked_at".into(), json!(iso_utc(now)));
    out.insert("error".into(), json!(error.or(comparison_error)));
    Value::Object(out)
}

/// `packaging.version.VERSION_PATTERN`.
static PEP440: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?ix)^\s*
        v?
        (?:(?P<epoch>[0-9]+)!)?
        (?P<release>[0-9]+(?:\.[0-9]+)*)
        (?P<pre>[-_\.]?(?P<pre_l>alpha|a|beta|b|preview|pre|c|rc)[-_\.]?(?P<pre_n>[0-9]+)?)?
        (?P<post>(?:-(?P<post_n1>[0-9]+))|(?:[-_\.]?(?P<post_l>post|rev|r)[-_\.]?(?P<post_n2>[0-9]+)?))?
        (?P<dev>[-_\.]?(?P<dev_l>dev)[-_\.]?(?P<dev_n>[0-9]+)?)?
        (?:\+(?P<local>[a-z0-9]+(?:[-_\.][a-z0-9]+)*))?
        \s*$",
    )
    .expect("PEP 440 pattern")
});

/// A local version part: strings sort before numbers.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum LocalPart {
    Text(String),
    Number(u128),
}

/// `packaging.version.Version._key`: epoch, release without trailing
/// zeros, pre (a dev-only release before every pre-release; none after
/// all), post, dev (none after all), local (none before all).
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Pep440 {
    epoch: u128,
    release: Vec<u128>,
    pre: (u8, u8, u128),
    post: (u8, u128),
    dev: (u8, u128),
    local: (u8, Vec<LocalPart>),
}

impl Pep440 {
    /// `Version(text)`; `Err(text)` like `InvalidVersion`.
    fn parse(text: &str) -> Result<Pep440, String> {
        let invalid = || text.to_owned();
        let caps = PEP440.captures(text).ok_or_else(invalid)?;
        let num = |name: &str| -> Result<Option<u128>, String> {
            caps.name(name)
                .map(|m| m.as_str().parse::<u128>().map_err(|_| invalid()))
                .transpose()
        };
        let mut release: Vec<u128> = caps["release"]
            .split('.')
            .map(|p| p.parse::<u128>().map_err(|_| invalid()))
            .collect::<Result<_, _>>()?;
        while release.len() > 1 && release.last() == Some(&0) {
            release.pop();
        }
        if release == [0] {
            release.clear();
        }
        let has_pre = caps.name("pre_l").is_some();
        let has_post = caps.name("post").is_some();
        let has_dev = caps.name("dev").is_some();
        let pre = if has_pre {
            let rank = match caps["pre_l"].to_lowercase().as_str() {
                "a" | "alpha" => 0,
                "b" | "beta" => 1,
                _ => 2,
            };
            (1, rank, num("pre_n")?.unwrap_or(0))
        } else if !has_post && has_dev {
            (0, 0, 0)
        } else {
            (2, 0, 0)
        };
        let post = if has_post {
            (1, num("post_n1")?.or(num("post_n2")?).unwrap_or(0))
        } else {
            (0, 0)
        };
        let dev = if has_dev {
            (0, num("dev_n")?.unwrap_or(0))
        } else {
            (1, 0)
        };
        let local = match caps.name("local") {
            None => (0, Vec::new()),
            Some(m) => (
                1,
                m.as_str()
                    .split(['-', '_', '.'])
                    .map(|p| match p.parse::<u128>() {
                        Ok(n) => LocalPart::Number(n),
                        Err(_) => LocalPart::Text(p.to_lowercase()),
                    })
                    .collect(),
            ),
        };
        Ok(Pep440 {
            epoch: num("epoch")?.unwrap_or(0),
            release,
            pre,
            post,
            dev,
            local,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Pep440 {
        Pep440::parse(s).unwrap()
    }

    #[test]
    fn orders_like_packaging() {
        // the order of packaging's own test list
        let ordered = [
            "1.0.dev456",
            "1.0a1",
            "1.0a2.dev456",
            "1.0a12.dev456",
            "1.0a12",
            "1.0b1.dev456",
            "1.0b2",
            "1.0b2.post345.dev456",
            "1.0b2.post345",
            "1.0rc1.dev456",
            "1.0rc1",
            "1.0",
            "1.0+abc.5",
            "1.0+abc.7",
            "1.0+5",
            "1.0.post456.dev34",
            "1.0.post456",
            "1.1.dev1",
            "1!0.1",
        ];
        for pair in ordered.windows(2) {
            assert!(v(pair[0]) < v(pair[1]), "{} < {}", pair[0], pair[1]);
        }
        assert_eq!(v("1.0"), v("1.0.0"));
        assert_eq!(v("1.0-alpha_1"), v("1.0a1"));
        assert_eq!(v("1.0-1"), v("1.0.post1"));
        assert!(v("0.7.10") > v("0.7.9"));
        assert!(Pep440::parse("latest").is_err());
    }

    #[test]
    fn normalizes_tags() {
        assert_eq!(normalize_version(Some(" v0.7.7 ")), Some("0.7.7".into()));
        assert_eq!(normalize_version(Some("")), None);
        assert_eq!(normalize_version(None), None);
    }
}
