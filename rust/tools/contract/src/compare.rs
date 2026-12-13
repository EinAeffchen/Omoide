//! Response normalization (as `record_api.py` stores responses) and the
//! comparison against a recording.

use std::collections::BTreeMap;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::rules::{Rule, pointer_matches};

/// The headers `record_api.py` keeps.
pub const KEPT_HEADERS: [&str; 5] = [
    "content-type",
    "content-range",
    "accept-ranges",
    "cache-control",
    "content-disposition",
];

/// Replaces every spelling of the profile copy's root with `{{ROOT}}`, like
/// the recorder's `_scrub` (native, forward slashes, JSON-escaped,
/// URL-quoted).
pub struct Scrubber {
    replacements: Vec<String>,
}

/// Python's `urllib.parse.quote(s)` (safe `/`).
fn py_quote(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"_.-~/".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

impl Scrubber {
    pub fn new(root: &str) -> Scrubber {
        let forward = root.replace('\\', "/");
        let escaped = serde_json::to_string(root).unwrap_or_default();
        let escaped = escaped[1..escaped.len() - 1].to_string();
        let mut replacements = vec![
            root.to_string(),
            forward.clone(),
            escaped,
            py_quote(&forward),
        ];
        replacements.sort();
        replacements.dedup();
        replacements.sort_by_key(|r| std::cmp::Reverse(r.len()));
        Scrubber { replacements }
    }

    pub fn scrub(&self, text: &str) -> String {
        let mut text = text.to_string();
        for r in &self.replacements {
            text = text.replace(r.as_str(), "{{ROOT}}");
        }
        text
    }
}

/// A response in the recorder's shape: `{status, headers, body}`.
pub fn normalize(
    status: u16,
    headers: &reqwest::header::HeaderMap,
    bytes: &[u8],
    scrub: &Scrubber,
) -> Value {
    let mut kept = serde_json::Map::new();
    for name in KEPT_HEADERS {
        if let Some(v) = headers.get(name).and_then(|v| v.to_str().ok()) {
            kept.insert(name.into(), Value::from(scrub.scrub(v)));
        }
    }
    let content_type = headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    let text = || scrub.scrub(&String::from_utf8_lossy(bytes));
    let body = if content_type.contains("application/json") {
        match serde_json::from_str::<Value>(&text()) {
            Ok(v) => json!({"kind": "json", "json": v}),
            Err(_) => json!({"kind": "text", "text": text()}),
        }
    } else if content_type.starts_with("text/") {
        json!({"kind": "text", "text": text()})
    } else {
        let digest = Sha256::digest(bytes);
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        json!({"kind": "binary", "length": bytes.len(), "sha256": hex})
    };
    json!({"status": status, "headers": Value::Object(kept), "body": body})
}

/// Replaces recorded ids by the actual ones in every string.
pub fn substitute(value: &Value, map: &BTreeMap<String, String>) -> Value {
    match value {
        Value::String(s) => Value::String(substitute_str(s, map)),
        Value::Array(a) => Value::Array(a.iter().map(|v| substitute(v, map)).collect()),
        Value::Object(o) => Value::Object(
            o.iter()
                .map(|(k, v)| (k.clone(), substitute(v, map)))
                .collect(),
        ),
        other => other.clone(),
    }
}

pub fn substitute_str(s: &str, map: &BTreeMap<String, String>) -> String {
    let mut out = s.to_string();
    for (from, to) in map {
        if !from.is_empty() {
            out = out.replace(from.as_str(), to);
        }
    }
    out
}

pub struct Comparison {
    pub diffs: Vec<String>,
    /// Diffs hidden by the rules (counted for the report).
    pub ignored: usize,
}

const MAX_DIFFS: usize = 25;

fn short(v: &Value) -> String {
    let s = v.to_string();
    if s.chars().count() > 160 {
        format!("{}…", s.chars().take(160).collect::<String>())
    } else {
        s
    }
}

/// Where two long texts part, with some context on both sides.
fn text_diff(expected: &str, actual: &str) -> String {
    let (e, a): (Vec<char>, Vec<char>) = (expected.chars().collect(), actual.chars().collect());
    let at = e.iter().zip(&a).take_while(|(x, y)| x == y).count();
    let window = |v: &[char]| {
        let from = at.saturating_sub(40);
        let to = (at + 80).min(v.len());
        Value::from(v[from..to].iter().collect::<String>()).to_string()
    };
    format!(
        "texts differ at char {at} (lengths {} vs expected {}): …{}… != expected …{}…",
        a.len(),
        e.len(),
        window(&a),
        window(&e)
    )
}

struct Walker<'a> {
    rules: &'a [&'a Rule],
    diffs: Vec<String>,
    ignored: usize,
}

impl Walker<'_> {
    fn ignored(&self, path: &[String]) -> bool {
        self.rules
            .iter()
            .any(|r| r.ignore.iter().any(|p| pointer_matches(p, path)))
    }

    fn tolerance(&self) -> f64 {
        self.rules
            .iter()
            .filter_map(|r| r.float_abs)
            .fold(0.0, f64::max)
    }

    fn diff(&mut self, path: &[String], msg: String) {
        if self.ignored(path) {
            self.ignored += 1;
        } else {
            let pointer = if path.is_empty() {
                "(body)".to_string()
            } else {
                format!("/{}", path.join("/"))
            };
            self.diffs.push(format!("{pointer}: {msg}"));
        }
    }

    fn walk(&mut self, expected: &Value, actual: &Value, path: &mut Vec<String>) {
        if self.ignored(path) {
            if expected != actual {
                self.ignored += 1;
            }
            return;
        }
        match (expected, actual) {
            (Value::Object(e), Value::Object(a)) => {
                for (k, ev) in e {
                    path.push(k.clone());
                    match a.get(k) {
                        Some(av) => self.walk(ev, av, path),
                        None => self.diff(path, format!("missing (expected {})", short(ev))),
                    }
                    path.pop();
                }
                for (k, av) in a {
                    if !e.contains_key(k) {
                        path.push(k.clone());
                        self.diff(path, format!("unexpected key (actual {})", short(av)));
                        path.pop();
                    }
                }
            }
            (Value::Array(e), Value::Array(a)) => {
                if e.len() != a.len() {
                    self.diff(path, format!("length {} != expected {}", a.len(), e.len()));
                }
                for (i, (ev, av)) in e.iter().zip(a).enumerate() {
                    path.push(i.to_string());
                    self.walk(ev, av, path);
                    path.pop();
                }
            }
            (Value::Number(e), Value::Number(a)) => {
                let same = match (e.as_i64(), a.as_i64()) {
                    (Some(x), Some(y)) => x == y,
                    _ => {
                        let (x, y) = (
                            e.as_f64().unwrap_or(f64::NAN),
                            a.as_f64().unwrap_or(f64::NAN),
                        );
                        x == y || (x - y).abs() <= self.tolerance()
                    }
                };
                if !same {
                    self.diff(path, format!("{} != expected {}", a, e));
                }
            }
            (e, a) if e == a => {}
            (Value::String(e), Value::String(a))
                if e.chars().count() > 160 || a.chars().count() > 160 =>
            {
                self.diff(path, text_diff(e, a))
            }
            (e, a) => self.diff(path, format!("{} != expected {}", short(a), short(e))),
        }
    }
}

/// Appends `Z` to the string values at `patterns` in a normalized
/// response's JSON body (record timestamps the target marks as UTC).
pub fn mark_utc(response: &mut Value, patterns: &[String]) {
    fn go(v: &mut Value, patterns: &[String], path: &mut Vec<String>) {
        match v {
            Value::Object(m) => {
                for (k, child) in m.iter_mut() {
                    path.push(k.clone());
                    go(child, patterns, path);
                    path.pop();
                }
            }
            Value::Array(a) => {
                for (i, child) in a.iter_mut().enumerate() {
                    path.push(i.to_string());
                    go(child, patterns, path);
                    path.pop();
                }
            }
            Value::String(s)
                if !s.ends_with('Z') && patterns.iter().any(|p| pointer_matches(p, path)) =>
            {
                s.push('Z');
            }
            _ => {}
        }
    }
    if patterns.is_empty() {
        return;
    }
    if let Some(body) = response.get_mut("body").and_then(|b| b.get_mut("json")) {
        go(body, patterns, &mut Vec::new());
    }
}

/// Compares an actual normalized response with the recorded one.
pub fn compare(expected: &Value, actual: &Value, rules: &[&Rule]) -> Comparison {
    let mut diffs = Vec::new();
    let mut ignored = 0;
    if expected["status"] != actual["status"] {
        if rules.iter().any(|r| r.status) {
            ignored += 1;
        } else {
            diffs.push(format!(
                "status {} != expected {}",
                actual["status"], expected["status"]
            ));
        }
    }
    for name in KEPT_HEADERS {
        let (e, a) = (&expected["headers"][name], &actual["headers"][name]);
        if e != a {
            if rules
                .iter()
                .any(|r| r.headers.iter().any(|h| h.eq_ignore_ascii_case(name)))
            {
                ignored += 1;
            } else {
                diffs.push(format!(
                    "header {name}: {} != expected {}",
                    short(a),
                    short(e)
                ));
            }
        }
    }
    let (eb, ab) = (&expected["body"], &actual["body"]);
    let mut walker = Walker {
        rules,
        diffs: Vec::new(),
        ignored: 0,
    };
    if eb["kind"] != ab["kind"] {
        walker.diff(
            &[],
            format!(
                "body kind {} != expected {} ({})",
                ab["kind"],
                eb["kind"],
                short(match ab["kind"].as_str() {
                    Some("text") => &ab["text"],
                    Some("json") => &ab["json"],
                    _ => ab,
                })
            ),
        );
    } else {
        match eb["kind"].as_str() {
            Some("json") => walker.walk(&eb["json"], &ab["json"], &mut Vec::new()),
            Some("text") => walker.walk(&eb["text"], &ab["text"], &mut Vec::new()),
            _ => walker.walk(eb, ab, &mut Vec::new()),
        }
    }
    diffs.extend(walker.diffs);
    ignored += walker.ignored;
    if diffs.len() > MAX_DIFFS {
        let more = diffs.len() - MAX_DIFFS;
        diffs.truncate(MAX_DIFFS);
        diffs.push(format!("… {more} more"));
    }
    Comparison { diffs, ignored }
}

/// Recorded → actual values at the rules' capture pointers.
pub fn captures(expected: &Value, actual: &Value, rules: &[&Rule]) -> BTreeMap<String, String> {
    fn visit(
        e: &Value,
        a: &Value,
        path: &mut Vec<String>,
        patterns: &[&str],
        out: &mut BTreeMap<String, String>,
    ) {
        let exact = patterns.iter().any(|p| {
            pointer_matches(p, path) && p.trim_start_matches('/').split('/').count() == path.len()
        });
        if exact {
            let as_text = |v: &Value| match v {
                Value::String(s) => Some(s.clone()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            };
            if let (Some(x), Some(y)) = (as_text(e), as_text(a))
                && x != y
            {
                out.insert(x, y);
            }
        }
        match (e, a) {
            (Value::Object(eo), Value::Object(ao)) => {
                for (k, ev) in eo {
                    if let Some(av) = ao.get(k) {
                        path.push(k.clone());
                        visit(ev, av, path, patterns, out);
                        path.pop();
                    }
                }
            }
            (Value::Array(ea), Value::Array(aa)) => {
                for (i, (ev, av)) in ea.iter().zip(aa).enumerate() {
                    path.push(i.to_string());
                    visit(ev, av, path, patterns, out);
                    path.pop();
                }
            }
            _ => {}
        }
    }
    let patterns: Vec<&str> = rules
        .iter()
        .flat_map(|r| r.capture.iter().map(String::as_str))
        .collect();
    let mut out = BTreeMap::new();
    if !patterns.is_empty() {
        visit(
            &expected["body"]["json"],
            &actual["body"]["json"],
            &mut Vec::new(),
            &patterns,
            &mut out,
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_marks() {
        let mut r = json!({"status": 200, "body": {"kind": "json", "json": {
            "items": [{"inserted_at": "2026-01-01T00:00:00", "created_at": "2026-01-01T00:00:00"}],
            "done": "2026-01-01T00:00:00Z", "n": null}}});
        mark_utc(
            &mut r,
            &["/**/inserted_at".into(), "/done".into(), "/n".into()],
        );
        assert_eq!(
            r["body"]["json"]["items"][0]["inserted_at"],
            "2026-01-01T00:00:00Z"
        );
        assert_eq!(
            r["body"]["json"]["items"][0]["created_at"],
            "2026-01-01T00:00:00"
        );
        assert_eq!(r["body"]["json"]["done"], "2026-01-01T00:00:00Z");
        assert_eq!(r["body"]["json"]["n"], Value::Null);
    }

    fn rule(ignore: &[&str], capture: &[&str]) -> Rule {
        Rule {
            reason: "test".into(),
            ignore: ignore.iter().map(|s| s.to_string()).collect(),
            capture: capture.iter().map(|s| s.to_string()).collect(),
            ..Rule::default()
        }
    }

    fn resp(body: Value) -> Value {
        json!({"status": 200, "headers": {"content-type": "application/json"}, "body": {"kind": "json", "json": body}})
    }

    #[test]
    fn scrub_like_the_recorder() {
        let s = Scrubber::new(r"C:\Temp\omoide-port-x");
        assert_eq!(
            s.scrub(r"C:\Temp\omoide-port-x\profile"),
            r"{{ROOT}}\profile"
        );
        assert_eq!(s.scrub("C:/Temp/omoide-port-x/a"), "{{ROOT}}/a");
        assert_eq!(
            s.scrub(r#""C:\\Temp\\omoide-port-x\\a""#),
            r#""{{ROOT}}\\a""#
        );
        assert_eq!(
            s.scrub("/originals/C%3A/Temp/omoide-port-x/a"),
            "/originals/{{ROOT}}/a"
        );
    }

    #[test]
    fn diffs_and_ignores() {
        let e =
            resp(json!({"id": "a", "items": [{"n": 1, "t": "x"}, {"n": 2.5, "t": "y"}], "k": 1.0}));
        let a = resp(
            json!({"id": "b", "items": [{"n": 1, "t": "z"}, {"n": 2.5000001, "t": "w"}], "k": 1, "extra": true}),
        );
        let none: Vec<&Rule> = Vec::new();
        let c = compare(&e, &a, &none);
        assert_eq!(
            c.diffs,
            [
                r#"/id: "b" != expected "a""#,
                r#"/items/0/t: "z" != expected "x""#,
                "/items/1/n: 2.5000001 != expected 2.5",
                r#"/items/1/t: "w" != expected "y""#,
                "/extra: unexpected key (actual true)",
            ]
        );
        let mut r = rule(&["/id", "/items/*/t", "/extra"], &[]);
        r.float_abs = Some(1e-6);
        let c = compare(&e, &a, &[&r]);
        assert!(c.diffs.is_empty(), "{:?}", c.diffs);
        assert_eq!(c.ignored, 4);
    }

    #[test]
    fn capture_maps_ids() {
        let r = rule(&["/id"], &["/id"]);
        let m = captures(
            &resp(json!({"id": "old", "x": "old"})),
            &resp(json!({"id": "new", "x": "old"})),
            &[&r],
        );
        assert_eq!(m.get("old").map(String::as_str), Some("new"));
        assert_eq!(
            substitute_str("/api/tasks/old/cancel", &m),
            "/api/tasks/new/cancel"
        );
    }

    #[test]
    fn legacy_cancel_recording_accepts_the_persisted_rust_row() {
        let rules: crate::rules::Rules = toml::from_str(include_str!("../ignore.toml")).unwrap();
        let expected = resp(json!({}));
        let actual = resp(json!({
            "id": "task", "task_type": "backfill_face_quality", "status": "cancelled",
            "total": 0, "processed": 0, "created_at": "created", "started_at": null,
            "finished_at": "finished"
        }));
        let route = "/api/tasks/{task_id}/cancel";
        assert!(
            compare(
                &expected,
                &actual,
                &rules.for_call("rust", 160, "POST", route)
            )
            .diffs
            .is_empty()
        );
        assert!(
            !compare(
                &expected,
                &actual,
                &rules.for_call("python", 160, "POST", route)
            )
            .diffs
            .is_empty()
        );
    }
}
