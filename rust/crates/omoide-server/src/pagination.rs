//! `app/pagination.py`: keyset (cursor) pagination. The cursor is
//! `urlsafe_b64encode(json.dumps([tag, *key_values]))`, datetimes as
//! `{"$dt": isoformat}`; a cursor from another ordering is rejected.

use base64::Engine;
use base64::engine::DecodePaddingMode;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig, URL_SAFE};
use chrono::NaiveDateTime;
use omoide_db::repo::sa_datetime;
use serde_json::{Map, Value};
use sqlx::sqlite::SqliteRow;
use sqlx::{QueryBuilder, Row, Sqlite};

use crate::error::{ApiError, ApiResult};
use crate::pyjson::{dumps_compact, py_dt};

/// What a key column holds, for reading it back into the next cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyKind {
    DateTime,
    Int,
    Float,
    Text,
}

/// `(expression, ascending)`; the last key must be unique.
#[derive(Debug, Clone, Copy)]
pub struct SortKey {
    pub expr: &'static str,
    pub ascending: bool,
    pub kind: KeyKind,
}

impl SortKey {
    pub const fn new(expr: &'static str, ascending: bool, kind: KeyKind) -> SortKey {
        SortKey {
            expr,
            ascending,
            kind,
        }
    }
}

/// A decoded cursor value, bound like SQLAlchemy binds it.
#[derive(Debug, Clone, PartialEq)]
pub enum Bind {
    Null,
    Int(i64),
    Float(f64),
    Text(String),
}

/// `datetime.fromisoformat` for the forms a cursor holds; an offset is
/// dropped (SQLAlchemy stores the wall clock).
fn from_isoformat(s: &str) -> Option<NaiveDateTime> {
    let mut text = s.trim_end_matches('Z');
    if let Some(i) = text.rfind(['+', '-']).filter(|&i| i > 10) {
        text = &text[..i];
    }
    let text = text.replacen(' ', "T", 1);
    [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%dT%H:%M",
    ]
    .iter()
    .find_map(|f| NaiveDateTime::parse_from_str(&text, f).ok())
    .or_else(|| {
        chrono::NaiveDate::parse_from_str(&text, "%Y-%m-%d")
            .ok()
            .and_then(|d| d.and_hms_opt(0, 0, 0))
    })
}

fn invalid() -> ApiError {
    ApiError::bad_request("Invalid cursor format")
}

fn decode_value(v: &Value) -> ApiResult<Bind> {
    Ok(match v {
        Value::Object(m) => {
            if let Some(dt) = m.get("$dt") {
                let dt = dt.as_str().and_then(from_isoformat).ok_or_else(invalid)?;
                Bind::Text(sa_datetime(dt))
            } else if let Some(d) = m.get("$d") {
                let d = d
                    .as_str()
                    .and_then(|s| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
                    .ok_or_else(invalid)?;
                Bind::Text(d.format("%Y-%m-%d").to_string())
            } else {
                return Err(invalid());
            }
        }
        Value::Null => Bind::Null,
        Value::Bool(b) => Bind::Int(i64::from(*b)),
        Value::Number(n) => match n.as_i64() {
            Some(i) => Bind::Int(i),
            None => Bind::Float(n.as_f64().unwrap_or(f64::NAN)),
        },
        Value::String(s) => Bind::Text(s.clone()),
        Value::Array(_) => return Err(ApiError::internal("cursor value is a list")),
    })
}

/// `base64.urlsafe_b64decode`: `-`/`_` or `+`/`/`, other characters
/// dropped, padding required.
fn b64decode(cursor: &str) -> Option<Vec<u8>> {
    let cleaned: String = cursor
        .chars()
        .map(|c| match c {
            '-' => '+',
            '_' => '/',
            c => c,
        })
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '='))
        .collect();
    let engine = GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        GeneralPurposeConfig::new()
            .with_decode_padding_mode(DecodePaddingMode::RequireCanonical)
            .with_decode_allow_trailing_bits(true),
    );
    engine.decode(cleaned).ok()
}

/// `decode_cursor(cursor, tag, key_count)`.
pub fn decode_cursor(cursor: &str, tag: &str, key_count: usize) -> ApiResult<Vec<Bind>> {
    let bytes = b64decode(cursor).ok_or_else(invalid)?;
    let decoded: Value = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    let Value::Array(items) = decoded else {
        return Err(invalid());
    };
    let values = items
        .iter()
        .skip(1)
        .map(decode_value)
        .collect::<ApiResult<Vec<_>>>()?;
    if values.len() != key_count || items[0] != tag {
        return Err(ApiError::bad_request(
            "Cursor does not match the requested sort",
        ));
    }
    Ok(values)
}

/// `encode_cursor(tag, values)`.
pub fn encode_cursor(tag: &str, values: Vec<Value>) -> String {
    let mut all = vec![Value::from(tag)];
    all.extend(values);
    URL_SAFE.encode(dumps_compact(&Value::Array(all)))
}

fn push_value(q: &mut QueryBuilder<Sqlite>, v: &Bind) {
    match v.clone() {
        Bind::Null => q.push_bind(None::<String>),
        Bind::Int(i) => q.push_bind(i),
        Bind::Float(f) => q.push_bind(f),
        Bind::Text(s) => q.push_bind(s),
    };
}

/// `keyset_after(keys, values)`: rows strictly after `values`, ANDed to
/// the query (which must already have a `WHERE`).
pub fn push_keyset_after(q: &mut QueryBuilder<Sqlite>, keys: &[SortKey], values: &[Bind]) {
    q.push(" AND (");
    for (i, key) in keys.iter().enumerate() {
        if i > 0 {
            q.push(" OR ");
        }
        q.push("(");
        for (j, prefix) in keys[..i].iter().enumerate() {
            q.push(prefix.expr).push(" = ");
            push_value(q, &values[j]);
            q.push(" AND ");
        }
        q.push(key.expr)
            .push(if key.ascending { " > " } else { " < " });
        push_value(q, &values[i]);
        q.push(")");
    }
    q.push(")");
}

/// The select-list entries holding the key values (`_page_key_i`).
pub fn key_columns(keys: &[SortKey]) -> String {
    keys.iter()
        .enumerate()
        .map(|(i, k)| format!(", {} AS _page_key_{i}", k.expr))
        .collect()
}

/// `ORDER BY` for the keys.
pub fn order_by(keys: &[SortKey]) -> String {
    let parts: Vec<String> = keys
        .iter()
        .map(|k| format!("{} {}", k.expr, if k.ascending { "ASC" } else { "DESC" }))
        .collect();
    format!(" ORDER BY {}", parts.join(", "))
}

fn row_key_values(row: &SqliteRow, keys: &[SortKey]) -> Vec<Value> {
    keys.iter()
        .enumerate()
        .map(|(i, k)| {
            let col = format!("_page_key_{i}");
            match k.kind {
                KeyKind::DateTime => match row.try_get::<Option<String>, _>(col.as_str()) {
                    Ok(Some(s)) => {
                        let mut m = Map::new();
                        m.insert("$dt".into(), Value::from(py_dt(&s)));
                        Value::Object(m)
                    }
                    _ => Value::Null,
                },
                KeyKind::Int => row
                    .try_get::<Option<i64>, _>(col.as_str())
                    .ok()
                    .flatten()
                    .map_or(Value::Null, Value::from),
                KeyKind::Float => row
                    .try_get::<Option<f64>, _>(col.as_str())
                    .ok()
                    .flatten()
                    .map_or(Value::Null, Value::from),
                KeyKind::Text => row
                    .try_get::<Option<String>, _>(col.as_str())
                    .ok()
                    .flatten()
                    .map_or(Value::Null, Value::from),
            }
        })
        .collect()
}

/// One page request: `keys`, `cursor=…, limit=…, tag=…`.
#[derive(Debug, Clone, Copy)]
pub struct Page<'a> {
    pub keys: &'a [SortKey],
    pub cursor: Option<&'a str>,
    pub limit: i64,
    pub tag: &'a str,
}

/// `paginate(session, stmt, keys, cursor=…, limit=…, tag=…)`.
///
/// `select` is the select list (without `SELECT`), `from_where` the rest of
/// the statement up to and including its `WHERE` conditions; `bind_where`
/// binds that part's parameters.
pub async fn paginate<T>(
    c: &mut sqlx::SqliteConnection,
    select: &str,
    from_where: &str,
    bind_where: impl FnOnce(&mut QueryBuilder<Sqlite>),
    page: Page<'_>,
) -> ApiResult<(Vec<T>, Option<String>)>
where
    T: for<'r> sqlx::FromRow<'r, SqliteRow> + Send + Unpin,
{
    fetch_page(c, select, from_where, bind_where, page, false).await
}

/// Return a continuation only if another row exists.
pub async fn paginate_with_lookahead<T>(
    c: &mut sqlx::SqliteConnection,
    select: &str,
    from_where: &str,
    bind_where: impl FnOnce(&mut QueryBuilder<Sqlite>),
    page: Page<'_>,
) -> ApiResult<(Vec<T>, Option<String>)>
where
    T: for<'r> sqlx::FromRow<'r, SqliteRow> + Send + Unpin,
{
    fetch_page(c, select, from_where, bind_where, page, true).await
}

async fn fetch_page<T>(
    c: &mut sqlx::SqliteConnection,
    select: &str,
    from_where: &str,
    bind_where: impl FnOnce(&mut QueryBuilder<Sqlite>),
    page: Page<'_>,
    lookahead: bool,
) -> ApiResult<(Vec<T>, Option<String>)>
where
    T: for<'r> sqlx::FromRow<'r, SqliteRow> + Send + Unpin,
{
    let Page {
        keys,
        cursor,
        limit,
        tag,
    } = page;
    let after = match cursor.filter(|c| !c.is_empty()) {
        Some(cursor) => Some(decode_cursor(cursor, tag, keys.len())?),
        None => None,
    };
    let mut q =
        QueryBuilder::<Sqlite>::new(format!("SELECT {select}{} {from_where}", key_columns(keys)));
    bind_where(&mut q);
    if let Some(values) = &after {
        push_keyset_after(&mut q, keys, values);
    }
    q.push(order_by(keys));
    let fetch_limit = limit.saturating_add(i64::from(lookahead));
    q.push(" LIMIT ").push_bind(fetch_limit);
    let mut rows: Vec<SqliteRow> = q.build().fetch_all(c).await?;
    let has_more = rows.len() as i64 == fetch_limit;
    if has_more && lookahead {
        rows.pop();
    }
    let next = if has_more {
        rows.last()
            .map(|r| encode_cursor(tag, row_key_values(r, keys)))
    } else {
        None
    };
    let items = rows
        .iter()
        .map(T::from_row)
        .collect::<Result<Vec<T>, _>>()?;
    Ok((items, next))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn cursors_round_trip_like_python() {
        // recorded by the Python app (fixtures 006, 022)
        let c = "WyJuZXdlc3QiLHsiJGR0IjoiMjAyNi0wMy0xNFQxNDo0MzoyNiJ9LDE2NTVd";
        assert_eq!(
            decode_cursor(c, "newest", 2).unwrap(),
            [
                Bind::Text("2026-03-14 14:43:26.000000".into()),
                Bind::Int(1655)
            ]
        );
        assert_eq!(
            encode_cursor(
                "newest",
                vec![json!({"$dt": "2026-03-14T14:43:26"}), json!(1655)]
            ),
            c
        );
        let c = "WyJsYXRlc3QiLHsiJGR0IjoiMjAyNi0wOS0xMVQwOTozNjo0MC45MTc5ODgifSwxNzQ2XQ==";
        assert_eq!(
            decode_cursor(c, "latest", 2).unwrap()[0],
            Bind::Text("2026-09-11 09:36:40.917988".into())
        );
        assert_eq!(
            encode_cursor(
                "latest",
                vec![json!({"$dt": "2026-09-11T09:36:40.917988"}), json!(1746)]
            ),
            c
        );
    }

    #[test]
    fn bad_cursors() {
        let detail = |r: ApiResult<Vec<Bind>>| match r {
            Err(ApiError::Http { detail, .. }) => detail.as_str().unwrap_or_default().to_string(),
            other => panic!("{other:?}"),
        };
        assert_eq!(
            detail(decode_cursor("!!!", "x", 1)),
            "Invalid cursor format"
        );
        assert_eq!(
            detail(decode_cursor("abc", "x", 1)),
            "Invalid cursor format"
        );
        let other_sort = encode_cursor("latest", vec![json!(1), json!(2)]);
        assert_eq!(
            detail(decode_cursor(&other_sort, "newest", 2)),
            "Cursor does not match the requested sort"
        );
        assert_eq!(
            detail(decode_cursor(&other_sort, "latest", 3)),
            "Cursor does not match the requested sort"
        );
        let unknown = URL_SAFE.encode(r#"["x",{"$q":1}]"#);
        assert_eq!(
            detail(decode_cursor(&unknown, "x", 1)),
            "Invalid cursor format"
        );
    }

    #[test]
    fn keyset_sql() {
        let keys = [
            SortKey::new("media.created_at", false, KeyKind::DateTime),
            SortKey::new("media.id", false, KeyKind::Int),
        ];
        let mut q = QueryBuilder::<Sqlite>::new("SELECT 1 FROM media WHERE 1");
        push_keyset_after(&mut q, &keys, &[Bind::Text("t".into()), Bind::Int(3)]);
        assert_eq!(
            q.sql().as_str(),
            "SELECT 1 FROM media WHERE 1 AND ((media.created_at < ?) OR \
             (media.created_at = ? AND media.id < ?))"
        );
        assert_eq!(
            order_by(&keys),
            " ORDER BY media.created_at DESC, media.id DESC"
        );
    }
}
