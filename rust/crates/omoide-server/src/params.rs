//! Request parameters parsed the way FastAPI/pydantic (lax mode) parses
//! strings, with pydantic's error entries. Errors are collected in
//! parameter declaration order, like FastAPI's 422 list.

use serde_json::{Map, Value};

use crate::error::{ApiError, ApiResult, ValidationItem};

const INT_MSG: &str = "Input should be a valid integer, unable to parse string as an integer";
const FLOAT_MSG: &str = "Input should be a valid number, unable to parse string as a number";
const BOOL_MSG: &str = "Input should be a valid boolean, unable to interpret input";

/// Underscores only between digits, as Python's number literals allow.
fn strip_underscores(s: &str) -> Option<String> {
    if !s.contains('_') {
        return Some(s.to_string());
    }
    let b = s.as_bytes();
    for (i, &c) in b.iter().enumerate() {
        if c == b'_' {
            let before = i > 0 && b[i - 1].is_ascii_digit();
            let after = b.get(i + 1).is_some_and(u8::is_ascii_digit);
            if !(before && after) {
                return None;
            }
        }
    }
    Some(s.replace('_', ""))
}

/// pydantic's str → int: whitespace stripped, optional sign, `_` between
/// digits, a fraction of only zeros allowed (`"12.0"`); no exponent or hex.
pub fn py_int(raw: &str) -> Option<i64> {
    let s = strip_underscores(raw.trim())?;
    let (sign, digits) = match s.as_bytes().first()? {
        b'+' => (1, &s[1..]),
        b'-' => (-1, &s[1..]),
        _ => (1, s.as_str()),
    };
    let int_part = match digits.split_once('.') {
        Some((int_part, frac)) if frac.bytes().all(|c| c == b'0') => int_part,
        Some(_) => return None,
        None => digits,
    };
    if int_part.is_empty() || !int_part.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let value: i64 = int_part.parse().ok()?;
    Some(sign * value)
}

/// pydantic's str → float (Python's `float()`): whitespace stripped, `_`
/// between digits, `inf`/`nan` accepted.
pub fn py_float(raw: &str) -> Option<f64> {
    let s = strip_underscores(raw.trim())?;
    if s.is_empty() {
        return None;
    }
    s.parse::<f64>().ok()
}

/// pydantic's str → bool.
pub fn py_bool(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "0" | "off" | "f" | "false" | "n" | "no" => Some(false),
        "1" | "on" | "t" | "true" | "y" | "yes" => Some(true),
        _ => None,
    }
}

/// The raw query string as Starlette parses it (`parse_qsl`, blank values
/// kept); a scalar parameter takes the last value.
#[derive(Debug, Default, Clone)]
pub struct QueryMap(Vec<(String, String)>);

impl QueryMap {
    pub fn parse(query: Option<&str>) -> QueryMap {
        QueryMap(
            form_urlencoded::parse(query.unwrap_or("").as_bytes())
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect(),
        )
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.0
            .iter()
            .rev()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    pub fn get_all(&self, name: &str) -> Vec<&str> {
        self.0
            .iter()
            .filter(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
            .collect()
    }
}

/// pydantic's `literal_error` for string literals: `'a' or 'b'`,
/// `'a', 'b' or 'c'`.
pub fn literal_error(loc: Vec<Value>, allowed: &[&str], input: Value) -> ValidationItem {
    let quoted: Vec<String> = allowed.iter().map(|a| format!("'{a}'")).collect();
    let expected = match quoted.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} or {last}", rest.join(", ")),
        _ => quoted.join(""),
    };
    let mut ctx = Map::new();
    ctx.insert("expected".into(), Value::from(expected.clone()));
    ValidationItem::new(
        "literal_error",
        loc,
        format!("Input should be {expected}"),
        input,
    )
    .with_ctx(ctx)
}

/// Collects validation errors in declaration order.
#[derive(Debug, Default)]
pub struct Checks {
    items: Vec<ValidationItem>,
}

fn loc(source: &str, name: &str) -> Vec<Value> {
    vec![Value::from(source), Value::from(name)]
}

impl Checks {
    pub fn new() -> Checks {
        Checks::default()
    }

    pub fn push(&mut self, item: ValidationItem) {
        self.items.push(item);
    }

    /// An `int` path parameter.
    pub fn path_int(&mut self, name: &str, raw: &str) -> Option<i64> {
        self.int_from("path", name, raw)
    }

    fn int_from(&mut self, source: &str, name: &str, raw: &str) -> Option<i64> {
        let v = py_int(raw);
        if v.is_none() {
            self.push(ValidationItem::new(
                "int_parsing",
                loc(source, name),
                INT_MSG,
                Value::from(raw),
            ));
        }
        v
    }

    /// An optional `int` query parameter (`None` when absent or invalid).
    pub fn query_int(&mut self, q: &QueryMap, name: &str) -> Option<i64> {
        q.get(name)
            .and_then(|raw| self.int_from("query", name, raw))
    }

    /// An optional `float` query parameter.
    pub fn query_float(&mut self, q: &QueryMap, name: &str) -> Option<f64> {
        let raw = q.get(name)?;
        let v = py_float(raw);
        if v.is_none() {
            self.push(ValidationItem::new(
                "float_parsing",
                loc("query", name),
                FLOAT_MSG,
                Value::from(raw),
            ));
        }
        v
    }

    /// An optional `bool` query parameter.
    pub fn query_bool(&mut self, q: &QueryMap, name: &str) -> Option<bool> {
        let raw = q.get(name)?;
        let v = py_bool(raw);
        if v.is_none() {
            self.push(ValidationItem::new(
                "bool_parsing",
                loc("query", name),
                BOOL_MSG,
                Value::from(raw),
            ));
        }
        v
    }

    /// `Query(…, ge=bound)` on a float: `shown` is the bound as written in
    /// Python (the message), `ctx` its value in the field's type. NaN fails.
    pub fn float_ge(&mut self, q: &QueryMap, name: &str, value: f64, bound: f64, shown: &str) {
        if value >= bound {
            return;
        }
        let mut ctx = Map::new();
        ctx.insert("ge".into(), Value::from(bound));
        self.push(
            ValidationItem::new(
                "greater_than_equal",
                loc("query", name),
                format!("Input should be greater than or equal to {shown}"),
                Value::from(q.get(name).unwrap_or_default()),
            )
            .with_ctx(ctx),
        );
    }

    /// A `Literal[...]` query parameter with a default.
    pub fn query_literal(
        &mut self,
        q: &QueryMap,
        name: &str,
        allowed: &[&str],
        default: &str,
    ) -> Option<String> {
        match q.get(name) {
            None => Some(default.to_string()),
            Some(raw) if allowed.contains(&raw) => Some(raw.to_string()),
            Some(raw) => {
                self.push(literal_error(loc("query", name), allowed, Value::from(raw)));
                None
            }
        }
    }

    /// An `int` query parameter with a default and `ge`/`le` bounds
    /// (`Query(default, ge=…, le=…)`).
    pub fn query_int_in(
        &mut self,
        q: &QueryMap,
        name: &str,
        default: i64,
        ge: Option<i64>,
        le: Option<i64>,
    ) -> Option<i64> {
        let Some(raw) = q.get(name) else {
            return Some(default);
        };
        let value = self.int_from("query", name, raw)?;
        let failed = if let Some(bound) = ge.filter(|b| value < *b) {
            Some((
                "greater_than_equal",
                "ge",
                "greater than or equal to",
                bound,
            ))
        } else {
            le.filter(|b| value > *b)
                .map(|bound| ("less_than_equal", "le", "less than or equal to", bound))
        };
        match failed {
            None => Some(value),
            Some((kind, key, text, bound)) => {
                let mut ctx = Map::new();
                ctx.insert(key.into(), Value::from(bound));
                self.push(
                    ValidationItem::new(
                        kind,
                        loc("query", name),
                        format!("Input should be {text} {bound}"),
                        Value::from(raw),
                    )
                    .with_ctx(ctx),
                );
                None
            }
        }
    }

    /// A `list[int]` query parameter (every occurrence, bad items reported
    /// at their index): `Query(...)` when `required` (absent: `missing`),
    /// else `Query([])`.
    pub fn query_int_list(&mut self, q: &QueryMap, name: &str, required: bool) -> Option<Vec<i64>> {
        let raw = q.get_all(name);
        if raw.is_empty() && required {
            self.push(ValidationItem::missing(loc("query", name)));
            return None;
        }
        let mut out = Some(Vec::with_capacity(raw.len()));
        for (i, item) in raw.iter().enumerate() {
            match py_int(item) {
                Some(n) => {
                    if let Some(list) = out.as_mut() {
                        list.push(n);
                    }
                }
                None => {
                    self.push(ValidationItem::new(
                        "int_parsing",
                        vec![Value::from("query"), Value::from(name), Value::from(i)],
                        INT_MSG,
                        Value::from(*item),
                    ));
                    out = None;
                }
            }
        }
        out
    }

    pub fn finish(self) -> ApiResult<()> {
        if self.items.is_empty() {
            Ok(())
        } else {
            Err(ApiError::Validation(self.items))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ints_like_pydantic() {
        // checked against FastAPI/pydantic (P4-1 probe)
        for (raw, want) in [
            ("12", Some(12)),
            (" 12 ", Some(12)),
            ("+12", Some(12)),
            ("1_000", Some(1000)),
            ("12.0", Some(12)),
            ("-3", Some(-3)),
            ("12.5", None),
            ("0x10", None),
            ("abc", None),
            ("1e2", None),
            ("", None),
            ("_1", None),
            ("1__0", None),
        ] {
            assert_eq!(py_int(raw), want, "{raw:?}");
        }
    }

    #[test]
    fn floats_and_bools_like_pydantic() {
        assert_eq!(py_float("1e3"), Some(1000.0));
        assert_eq!(py_float(" 1 "), Some(1.0));
        assert_eq!(py_float("1_0"), Some(10.0));
        assert!(py_float("inf").unwrap().is_infinite());
        assert!(py_float("nan").unwrap().is_nan());
        assert_eq!(py_float(""), None);
        assert_eq!(py_float("abc"), None);
        for t in ["yes", "1", "TRUE", "t", "on", "y"] {
            assert_eq!(py_bool(t), Some(true), "{t}");
        }
        for f in ["off", "0", "no", "f", "False", "n"] {
            assert_eq!(py_bool(f), Some(false), "{f}");
        }
        assert_eq!(py_bool("maybe"), None);
    }

    #[test]
    fn query_last_value_wins_and_errors_in_order() {
        let q = QueryMap::parse(Some("start=1&start=2&n=x&b=%20yes"));
        assert_eq!(q.get("start"), Some("2"));
        let mut c = Checks::new();
        assert_eq!(c.path_int("media_id", "x"), None);
        assert_eq!(c.query_float(&q, "start"), Some(2.0));
        assert_eq!(c.query_int(&q, "n"), None);
        assert_eq!(c.query_bool(&q, "b"), Some(true));
        c.float_ge(&q, "start", f64::NAN, 0.0, "0");
        let Err(ApiError::Validation(items)) = c.finish() else {
            panic!("expected 422");
        };
        let kinds: Vec<_> = items.iter().map(|i| i.kind).collect();
        assert_eq!(kinds, ["int_parsing", "int_parsing", "greater_than_equal"]);
    }

    #[test]
    fn literals_and_bounds() {
        let q = QueryMap::parse(Some("sort=oldest&limit=0&n=201&m=5"));
        let mut c = Checks::new();
        assert_eq!(
            c.query_literal(&q, "sort", &["newest", "latest"], "newest"),
            None
        );
        assert_eq!(c.query_literal(&q, "x", &["a"], "a"), Some("a".into()));
        assert_eq!(c.query_int_in(&q, "limit", 100, Some(1), Some(200)), None);
        assert_eq!(c.query_int_in(&q, "n", 100, Some(1), Some(200)), None);
        assert_eq!(c.query_int_in(&q, "m", 100, Some(1), Some(200)), Some(5));
        assert_eq!(
            c.query_int_in(&q, "absent", 100, Some(1), Some(200)),
            Some(100)
        );
        let Err(ApiError::Validation(items)) = c.finish() else {
            panic!("expected 422");
        };
        assert_eq!(items[0].msg, "Input should be 'newest' or 'latest'");
        assert_eq!(items[1].msg, "Input should be greater than or equal to 1");
        assert_eq!(items[2].msg, "Input should be less than or equal to 200");
        let four = literal_error(
            Vec::new(),
            &["latest", "newest", "oldest", "path"],
            Value::Null,
        );
        assert_eq!(
            four.msg,
            "Input should be 'latest', 'newest', 'oldest' or 'path'"
        );
    }
}
