//! CLIP text cleaning: `app/clip_onnx.py::_clean_text` (open_clip's
//! "whitespace" cleaner) = `html.unescape` twice, then
//! `" ".join(text.split())`.

use super::html5_entities::{HTML5, INVALID_CHARREFS, INVALID_CODEPOINTS};

/// `_clean_text(text)`.
pub fn clean_text(text: &str) -> String {
    let unescaped = unescape(&unescape(text));
    join_py_split(&unescaped)
}

/// Python's `str.isspace()` for one character: Unicode `White_Space` plus the
/// ASCII information separators U+001C..U+001F, which Python's `str.split()`
/// also splits on (Rust's `char::is_whitespace` does not).
pub fn py_is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// `" ".join(s.split())`.
pub fn join_py_split(s: &str) -> String {
    s.split(py_is_space)
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Python's `html.unescape` (CPython `Lib/html/__init__.py`): replaces the
/// matches of `&(#[0-9]+;?|#[xX][0-9a-fA-F]+;?|[^\t\n\f <&#;]{1,32};?)`.
pub fn unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        match match_charref(after) {
            Some(len) => {
                out.push_str(&replace_charref(&after[..len]));
                rest = &after[len..];
            }
            None => {
                out.push('&');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Length in bytes of the reference after `&`, or `None` when the regex
/// doesn't match there.
fn match_charref(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let with_semicolon = |end: usize| {
        if bytes.get(end) == Some(&b';') {
            end + 1
        } else {
            end
        }
    };
    if bytes.first() == Some(&b'#') {
        if matches!(bytes.get(1), Some(b'x' | b'X')) {
            let digits = bytes[2..]
                .iter()
                .take_while(|b| b.is_ascii_hexdigit())
                .count();
            if digits > 0 {
                return Some(with_semicolon(2 + digits));
            }
            // falls through: `#x` without digits; `#` can't start a name
        }
        let digits = bytes[1..].iter().take_while(|b| b.is_ascii_digit()).count();
        if digits > 0 {
            return Some(with_semicolon(1 + digits));
        }
        return None;
    }
    // `[^\t\n\f <&#;]{1,32}` counts code points.
    let mut end = 0;
    for (count, (i, c)) in s.char_indices().enumerate() {
        if count == 32 || matches!(c, '\t' | '\n' | '\u{c}' | ' ' | '<' | '&' | '#' | ';') {
            break;
        }
        end = i + c.len_utf8();
    }
    if end == 0 {
        None
    } else {
        Some(with_semicolon(end))
    }
}

/// `_replace_charref` for the matched text (without the `&`).
fn replace_charref(s: &str) -> String {
    if let Some(num) = s.strip_prefix('#') {
        let num = num.trim_end_matches(';');
        let value = if let Some(hex) = num.strip_prefix(['x', 'X']) {
            u32::from_str_radix(hex, 16).ok()
        } else {
            num.parse::<u32>().ok()
        };
        // Overflowing literals are > 0x10FFFF in Python's big ints too.
        let Some(value) = value else {
            return "\u{fffd}".to_owned();
        };
        if let Ok(i) = INVALID_CHARREFS.binary_search_by_key(&value, |(k, _)| *k) {
            return INVALID_CHARREFS[i].1.to_owned();
        }
        if (0xD800..=0xDFFF).contains(&value) || value > 0x10FFFF {
            return "\u{fffd}".to_owned();
        }
        if INVALID_CODEPOINTS.binary_search(&value).is_ok() {
            return String::new();
        }
        return char::from_u32(value).map(String::from).unwrap_or_default();
    }
    if let Some(value) = lookup(s) {
        return value.to_owned();
    }
    // The longest prefix that is an entity (at least 2 characters), as the
    // standard defines for references without `;`.
    let boundaries: Vec<usize> = s.char_indices().map(|(i, _)| i).skip(2).collect();
    for &cut in boundaries.iter().rev() {
        if let Some(value) = lookup(&s[..cut]) {
            return format!("{value}{}", &s[cut..]);
        }
    }
    format!("&{s}")
}

fn lookup(name: &str) -> Option<&'static str> {
    HTML5
        .binary_search_by(|(k, _)| k.as_bytes().cmp(name.as_bytes()))
        .ok()
        .map(|i| HTML5[i].1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_unescape_cases() {
        // Expected values from CPython 3.13 `html.unescape`.
        let cases = [
            ("no entities", "no entities"),
            ("&amp;", "&"),
            ("&amp", "&"),
            ("&ampx", "&x"),
            ("&notit;", "¬it;"),
            ("&notin;", "∉"),
            ("&lt;b&gt;", "<b>"),
            ("&#39;&#x27;&#X27", "'''"),
            ("&#128512;", "😀"),
            ("&#0;", "\u{fffd}"),
            ("&#x80;", "€"),
            ("&#xD800;", "\u{fffd}"),
            ("&#1;", ""),
            ("&#99999999999999999999;", "\u{fffd}"),
            ("&#;", "&#;"),
            ("&#x;", "&#x;"),
            ("& amp", "& amp"),
            ("&unknown;", "&unknown;"),
            ("&amp;amp;", "&amp;"),
            ("a&b&c", "a&b&c"),
            ("&Eacute;t&eacute;", "Été"),
        ];
        for (input, want) in cases {
            assert_eq!(unescape(input), want, "{input:?}");
        }
    }

    #[test]
    fn clean_text_unescapes_twice_and_collapses_whitespace() {
        assert_eq!(clean_text("  a&amp;amp;b \t\n c  "), "a&b c");
        assert_eq!(clean_text("x\u{1c}y\u{a0}z\u{3000}w"), "x y z w");
        assert_eq!(clean_text(""), "");
    }
}
