//! `app/xmp.py`: standard XMP interchange through sidecar files, written
//! so the bytes match Python's `xml.etree.ElementTree` output.
//!
//! - [`Element`] is a small ElementTree: namespaced tags and attributes in
//!   document order, `text`/`tail`, comments and processing instructions
//!   dropped (like `ET.fromstring`), the root's tail lost.
//! - [`serialize`] is `ET.tostring(root, encoding="utf-8",
//!   xml_declaration=True)`: registered prefixes, `ns0`, `ns1`, … for the
//!   rest, all `xmlns` on the root sorted by prefix, `<x />` for empty
//!   elements, ElementTree's escaping.
//! - [`import_sidecar`] / [`export_sidecar`] work on [`XmpMedia`], a plain
//!   copy of the fields Python's functions touch; the caller loads it from
//!   and stores it to the database (tags by name, the `ExifData` row,
//!   `xmp_state`). An import that fails leaves the media unchanged (Python:
//!   the caller's savepoint rolls back).
//! - [`write_gps_sidecar`] is `update_exif_gps`'s RAW branch;
//!   [`link_derivatives`] decides `derived_from_id` without the database.
//!
//! Originals are never opened for writing here.

use std::collections::{BTreeMap, HashMap};
use std::io::Write as _;
use std::path::{Path, PathBuf};

use quick_xml::NsReader;
use quick_xml::events::Event;
use quick_xml::name::ResolveResult;
use serde_json::{Map, Value, json};

use crate::decode::is_raw_path;
use crate::pyfmt::py_repr_f64;

/// `xmp.NS`: the prefixes Omoide registers with ElementTree.
pub const NS: [(&str, &str); 11] = [
    ("x", "adobe:ns:meta/"),
    ("rdf", "http://www.w3.org/1999/02/22-rdf-syntax-ns#"),
    ("xmp", "http://ns.adobe.com/xap/1.0/"),
    ("dc", "http://purl.org/dc/elements/1.1/"),
    ("lr", "http://ns.adobe.com/lightroom/1.0/"),
    ("exif", "http://ns.adobe.com/exif/1.0/"),
    ("photoshop", "http://ns.adobe.com/photoshop/1.0/"),
    ("Iptc4xmpExt", "http://iptc.org/std/Iptc4xmpExt/2008-02-29/"),
    (
        "Iptc4xmpCore",
        "http://iptc.org/std/Iptc4xmpCore/1.0/xmlns/",
    ),
    ("xmpMM", "http://ns.adobe.com/xap/1.0/mm/"),
    ("stRef", "http://ns.adobe.com/xap/1.0/sType/ResourceRef#"),
];

/// The XML namespace (`xml:lang`).
pub const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";

/// ElementTree's built-in prefixes (`ET._namespace_map`) plus [`NS`].
fn known_prefix(uri: &str) -> Option<&'static str> {
    const BUILTIN: [(&str, &str); 7] = [
        ("xml", XML_NS),
        ("html", "http://www.w3.org/1999/xhtml"),
        ("rdf", "http://www.w3.org/1999/02/22-rdf-syntax-ns#"),
        ("wsdl", "http://schemas.xmlsoap.org/wsdl/"),
        ("xs", "http://www.w3.org/2001/XMLSchema"),
        ("xsi", "http://www.w3.org/2001/XMLSchema-instance"),
        ("dc", "http://purl.org/dc/elements/1.1/"),
    ];
    NS.iter()
        .chain(BUILTIN.iter())
        .find(|(_, u)| *u == uri)
        .map(|(p, _)| *p)
}

#[derive(Debug, thiserror::Error)]
pub enum XmpError {
    /// `xml.etree.ElementTree.ParseError`.
    #[error("{0}")]
    Parse(String),
    /// `ValueError` (unsupported document, bad rating or coordinate).
    #[error("{0}")]
    Value(String),
    /// `PermissionError` from `ensure_media_path_writable`.
    #[error("{0}")]
    Permission(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// An ElementTree name: `{uri}local` or a bare `local`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct QName {
    pub ns: Option<String>,
    pub local: String,
}

impl QName {
    /// `q("prefix:local")` with a prefix from [`NS`] (or `xml`).
    pub fn q(name: &str) -> QName {
        let (prefix, local) = name.split_once(':').expect("prefixed name");
        let uri = if prefix == "xml" {
            XML_NS
        } else {
            NS.iter()
                .find(|(p, _)| *p == prefix)
                .map(|(_, u)| *u)
                .unwrap_or_else(|| panic!("unknown prefix {prefix}"))
        };
        QName {
            ns: Some(uri.to_owned()),
            local: local.to_owned(),
        }
    }
}

/// An ElementTree element.
#[derive(Debug, Clone, PartialEq)]
pub struct Element {
    pub tag: QName,
    pub attrs: Vec<(QName, String)>,
    pub text: Option<String>,
    pub tail: Option<String>,
    pub children: Vec<Element>,
}

impl Element {
    pub fn new(tag: QName) -> Self {
        Element {
            tag,
            attrs: Vec::new(),
            text: None,
            tail: None,
            children: Vec::new(),
        }
    }

    /// `elem.get(name)`.
    pub fn get(&self, name: &QName) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    /// `elem.set(name, value)` (keeps an existing attribute's position).
    pub fn set(&mut self, name: QName, value: String) {
        match self.attrs.iter_mut().find(|(k, _)| *k == name) {
            Some(slot) => slot.1 = value,
            None => self.attrs.push((name, value)),
        }
    }

    /// `elem.iter()`: this element and its descendants, document order.
    pub fn iter(&self) -> Vec<&Element> {
        let mut out = vec![self];
        for c in &self.children {
            out.extend(c.iter());
        }
        out
    }

    /// `elem.iter(tag)` without `elem` itself (`.//tag` in `find`).
    pub fn descendants(&self, tag: &QName) -> Vec<&Element> {
        self.children
            .iter()
            .flat_map(|c| c.iter())
            .filter(|e| e.tag == *tag)
            .collect()
    }

    /// `elem.find(tag)`: the first direct child.
    pub fn child(&self, tag: &QName) -> Option<&Element> {
        self.children.iter().find(|c| c.tag == *tag)
    }

    /// `elem.findall(tag)`: the direct children.
    pub fn children_named<'a>(&'a self, tag: &'a QName) -> impl Iterator<Item = &'a Element> {
        self.children.iter().filter(move |c| c.tag == *tag)
    }

    /// `ET.SubElement(self, tag)`.
    pub fn sub_element(&mut self, tag: QName) -> &mut Element {
        self.children.push(Element::new(tag));
        self.children.last_mut().expect("just pushed")
    }

    fn for_each_mut(&mut self, f: &mut impl FnMut(&mut Element)) {
        f(self);
        for c in &mut self.children {
            c.for_each_mut(f);
        }
    }

    fn first_mut(&mut self, tag: &QName) -> Option<&mut Element> {
        if self.tag == *tag {
            return Some(self);
        }
        self.children.iter_mut().find_map(|c| c.first_mut(tag))
    }
}

// ---------------------------------------------------------------------------
// Parsing and serialization
// ---------------------------------------------------------------------------

/// `ET.fromstring(data)` for UTF-8 documents.
pub fn parse(data: &[u8]) -> Result<Element, XmpError> {
    parse_document(data).map(|(root, _)| root)
}

fn parse_document(data: &[u8]) -> Result<(Element, std::ops::Range<usize>), XmpError> {
    let without_bom = data.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(data);
    let bom_len = data.len() - without_bom.len();
    let data = without_bom;
    let text = std::str::from_utf8(data)
        .map_err(|_| XmpError::Parse("not well-formed (invalid token)".into()))?;
    let perr = |e: &dyn std::fmt::Display| XmpError::Parse(e.to_string());
    let mut reader = NsReader::from_str(text);
    let mut stack: Vec<Element> = Vec::new();
    let mut root: Option<Element> = None;
    let mut root_span = 0..0;
    let mut data = String::new();
    // ElementTree's TreeBuilder: character data goes to the open element's
    // text until a child closes, then to that child's tail.
    let mut tail_mode = false;

    fn flush(stack: &mut [Element], data: &mut String, tail_mode: bool) {
        if data.is_empty() {
            return;
        }
        let text = std::mem::take(data);
        if let Some(top) = stack.last_mut() {
            if tail_mode {
                if let Some(last) = top.children.last_mut() {
                    last.tail = Some(text);
                }
            } else {
                top.text = Some(text);
            }
        }
    }

    let resolve = |res: ResolveResult<'_>| -> Result<Option<String>, XmpError> {
        match res {
            ResolveResult::Bound(ns) => Ok(Some(ns.as_ref().to_owned())),
            ResolveResult::Unbound => Ok(None),
            ResolveResult::Unknown(p) => Err(XmpError::Parse(format!("unbound prefix: {p}"))),
        }
    };

    loop {
        let start = reader.buffer_position() as usize + bom_len;
        let event = reader.read_event().map_err(|e| perr(&e))?;
        match event {
            Event::Start(ref e) | Event::Empty(ref e) => {
                if root.is_some() && stack.is_empty() {
                    return Err(XmpError::Parse("junk after document element".into()));
                }
                if stack.is_empty() {
                    root_span.start = start;
                }
                let (res, local) = reader.resolver_mut().resolve(e.name(), true);
                let tag = QName {
                    ns: resolve(res)?,
                    local: local.as_ref().to_owned(),
                };
                let mut elem = Element::new(tag);
                for attr in e.attributes() {
                    let attr = attr.map_err(|e| perr(&e))?;
                    let key = attr.key.as_ref();
                    if key == "xmlns" || key.starts_with("xmlns:") {
                        continue;
                    }
                    let (res, local) = reader.resolver_mut().resolve(attr.key, false);
                    let name = QName {
                        ns: resolve(res)?,
                        local: local.as_ref().to_owned(),
                    };
                    let value = attr
                        .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                        .map_err(|e| perr(&e))?
                        .into_owned();
                    if elem.attrs.iter().any(|(k, _)| *k == name) {
                        return Err(XmpError::Parse("duplicate attribute".into()));
                    }
                    elem.attrs.push((name, value));
                }
                flush(&mut stack, &mut data, tail_mode);
                tail_mode = false;
                stack.push(elem);
                if matches!(event, Event::Empty(_)) {
                    let elem = stack.pop().expect("pushed");
                    match stack.last_mut() {
                        Some(parent) => parent.children.push(elem),
                        None => root = Some(elem),
                    }
                    tail_mode = true;
                }
            }
            Event::End(_) => {
                flush(&mut stack, &mut data, tail_mode);
                let elem = stack
                    .pop()
                    .ok_or_else(|| XmpError::Parse("mismatched tag".into()))?;
                match stack.last_mut() {
                    Some(parent) => parent.children.push(elem),
                    None => root = Some(elem),
                }
                tail_mode = true;
            }
            Event::Text(t) => {
                let content = t.xml10_content();
                if stack.is_empty() {
                    if !content.trim_matches([' ', '\t', '\r', '\n']).is_empty() {
                        return Err(XmpError::Parse(if root.is_some() {
                            "junk after document element".into()
                        } else {
                            "syntax error".into()
                        }));
                    }
                } else {
                    data.push_str(&content);
                }
            }
            Event::CData(c) => {
                if stack.is_empty() {
                    return Err(XmpError::Parse("syntax error".into()));
                }
                data.push_str(&c.xml10_content());
            }
            Event::GeneralRef(r) => {
                let ch = if r.is_char_ref() {
                    r.resolve_char_ref().map_err(|e| perr(&e))?.ok_or_else(|| {
                        XmpError::Parse("reference to invalid character number".into())
                    })?
                } else {
                    match r.as_ref() {
                        "amp" => '&',
                        "lt" => '<',
                        "gt" => '>',
                        "quot" => '"',
                        "apos" => '\'',
                        _ => return Err(XmpError::Parse("undefined entity".into())),
                    }
                };
                if stack.is_empty() {
                    return Err(XmpError::Parse("syntax error".into()));
                }
                data.push(ch);
            }
            Event::Comment(_) | Event::PI(_) if !stack.is_empty() => {
                flush(&mut stack, &mut data, tail_mode);
                let end = reader.buffer_position() as usize;
                let mut node = Element::new(QName {
                    ns: None,
                    local: "#markup".into(),
                });
                node.text = Some(text[start - bom_len..end].to_owned());
                stack.last_mut().expect("open element").children.push(node);
                tail_mode = true;
            }
            Event::Comment(_) | Event::PI(_) | Event::Decl(_) => {}
            Event::DocType(_) => return Err(XmpError::Parse("DOCTYPE not supported".into())),
            Event::Eof => break,
        }
        if root.is_some() && root_span.end == 0 {
            root_span.end = reader.buffer_position() as usize + bom_len;
        }
    }
    if !stack.is_empty() {
        return Err(XmpError::Parse("no element found".into()));
    }
    root.map(|root| (root, root_span))
        .ok_or_else(|| XmpError::Parse("no element found".into()))
}

fn escape_cdata(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn escape_attrib(s: &str) -> String {
    escape_cdata(s)
        .replace('"', "&quot;")
        .replace('\r', "&#13;")
        .replace('\n', "&#10;")
        .replace('\t', "&#09;")
}

/// `ET.tostring(root, encoding="utf-8", xml_declaration=True)`.
pub fn serialize(root: &Element) -> Vec<u8> {
    serialize_document(root, b"<?xml version='1.0' encoding='utf-8'?>\n", &[])
}

fn serialize_document(root: &Element, prefix: &[u8], suffix: &[u8]) -> Vec<u8> {
    // _namespaces: uri → prefix, in discovery order (tags, then attribute
    // names, element by element in document order).
    let mut namespaces: Vec<(String, String)> = Vec::new();
    let mut add = |name: &QName| {
        let Some(uri) = &name.ns else { return };
        if uri == XML_NS || namespaces.iter().any(|(u, _)| u == uri) {
            return;
        }
        let prefix = known_prefix(uri)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("ns{}", namespaces.len()));
        namespaces.push((uri.clone(), prefix));
    };
    for e in root.iter() {
        add(&e.tag);
        for (k, _) in &e.attrs {
            add(k);
        }
    }
    let prefixes: HashMap<&str, &str> = namespaces
        .iter()
        .map(|(u, p)| (u.as_str(), p.as_str()))
        .collect();
    let qname = |name: &QName| -> String {
        match &name.ns {
            None => name.local.clone(),
            Some(uri) if uri == XML_NS => format!("xml:{}", name.local),
            Some(uri) => format!("{}:{}", prefixes[uri.as_str()], name.local),
        }
    };
    let mut sorted = namespaces.clone();
    sorted.sort_by(|a, b| a.1.cmp(&b.1));

    fn write(
        out: &mut String,
        e: &Element,
        qname: &dyn Fn(&QName) -> String,
        decls: Option<&[(String, String)]>,
    ) {
        if e.tag.local == "#markup" && e.tag.ns.is_none() {
            out.push_str(e.text.as_deref().unwrap_or_default());
            if let Some(tail) = &e.tail {
                out.push_str(&escape_cdata(tail));
            }
            return;
        }
        let tag = qname(&e.tag);
        out.push('<');
        out.push_str(&tag);
        if let Some(decls) = decls {
            for (uri, prefix) in decls {
                out.push_str(&format!(" xmlns:{prefix}=\"{}\"", escape_attrib(uri)));
            }
        }
        for (k, v) in &e.attrs {
            out.push_str(&format!(" {}=\"{}\"", qname(k), escape_attrib(v)));
        }
        let text = e.text.as_deref().filter(|t| !t.is_empty());
        if text.is_some() || !e.children.is_empty() {
            out.push('>');
            if let Some(t) = text {
                out.push_str(&escape_cdata(t));
            }
            for c in &e.children {
                write(out, c, qname, None);
            }
            out.push_str(&format!("</{tag}>"));
        } else {
            out.push_str(" />");
        }
        if let Some(tail) = e.tail.as_deref().filter(|t| !t.is_empty()) {
            out.push_str(&escape_cdata(tail));
        }
    }
    let mut body = String::new();
    write(&mut body, root, &qname, Some(&sorted));
    let mut out = Vec::with_capacity(prefix.len() + body.len() + suffix.len());
    out.extend(prefix);
    out.extend(body.as_bytes());
    out.extend(suffix);
    out
}

// ---------------------------------------------------------------------------
// xmp.py helpers
// ---------------------------------------------------------------------------

/// `sidecar_path(path)`: `<photo>.xmp`, unless only `<stem>.xmp` exists.
pub fn sidecar_path(path: &Path) -> PathBuf {
    let path = pathlib(path);
    let mut appended = path.as_os_str().to_owned();
    appended.push(".xmp");
    let appended = PathBuf::from(appended);
    let stem = path.with_extension("xmp");
    if appended.exists() || !stem.exists() {
        appended
    } else {
        stem
    }
}

/// `Path(p)` as pathlib spells it: separators unified (`\` on Windows),
/// repeated separators, `.` components and a trailing separator dropped.
pub fn pathlib(path: &Path) -> PathBuf {
    let mut out: PathBuf = path.components().collect();
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    out
}

/// `read_tree(path)`: at most 16 MiB, no DOCTYPE/ENTITY, at least one
/// `rdf:Description` below the root.
pub fn read_tree(path: &Path) -> Result<Element, XmpError> {
    read_document(path).map(|(root, _, _)| root)
}

fn read_document(path: &Path) -> Result<(Element, Vec<u8>, Vec<u8>), XmpError> {
    let data = std::fs::read(path)?;
    let upper = data.to_ascii_uppercase();
    if data.len() > 16 * 1024 * 1024
        || find(&upper, b"<!DOCTYPE").is_some()
        || find(&upper, b"<!ENTITY").is_some()
    {
        return Err(XmpError::Value(
            "Unsupported or oversized XMP document".into(),
        ));
    }
    let (root, span) = parse_document(&data)?;
    if root.descendants(&QName::q("rdf:Description")).is_empty() {
        return Err(XmpError::Value("XMP has no RDF description".into()));
    }
    Ok((root, data[..span.start].to_vec(), data[span.end..].to_vec()))
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// `values(root, name)`: attribute and element forms on every
/// `rdf:Description`; containers yield their `rdf:li` items (titles and
/// descriptions only the `x-default` one, else the first).
pub fn values(root: &Element, name: &str) -> Vec<String> {
    let key = QName::q(name);
    let li = QName::q("rdf:li");
    let lang = QName {
        ns: Some(XML_NS.into()),
        local: "lang".into(),
    };
    let containers = ["rdf:Bag", "rdf:Seq", "rdf:Alt"].map(QName::q);
    let mut result = Vec::new();
    for desc in root.iter() {
        if desc.tag != QName::q("rdf:Description") {
            continue;
        }
        if let Some(v) = desc.get(&key) {
            result.push(v.to_owned());
        }
        for node in desc.children_named(&key) {
            let mut items = node.descendants(&li);
            if !items.is_empty() || containers.iter().any(|c| node.child(c).is_some()) {
                if name == "dc:title" || name == "dc:description" {
                    items.sort_by_key(|n| n.get(&lang) != Some("x-default"));
                    items.truncate(1);
                }
                result.extend(items.iter().map(|n| n.text.clone().unwrap_or_default()));
            } else {
                result.push(node.text.clone().unwrap_or_default());
            }
        }
    }
    result
}

/// Python's `float(text)`: surrounding whitespace, `_` between digits,
/// `nan`/`inf`/`infinity`.
fn py_float(text: &str) -> Option<f64> {
    let t = text.trim();
    let b = t.as_bytes();
    for (i, &c) in b.iter().enumerate() {
        if c == b'_'
            && !(i > 0 && b[i - 1].is_ascii_digit() && b.get(i + 1).is_some_and(u8::is_ascii_digit))
        {
            return None;
        }
    }
    let t = t.replace('_', "");
    let lower = t.to_ascii_lowercase();
    let body = lower.trim_start_matches(['+', '-']);
    if lower.len() - body.len() > 1 {
        return None;
    }
    if matches!(body, "nan" | "inf" | "infinity") {
        return lower.parse().ok().or(Some(if body == "nan" {
            f64::NAN
        } else if lower.starts_with('-') {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        }));
    }
    if body.is_empty()
        || !body
            .bytes()
            .all(|c| c.is_ascii_digit() || matches!(c, b'.' | b'e' | b'+' | b'-'))
    {
        return None;
    }
    t.parse().ok()
}

/// Python's `int(text)` for a rating.
fn py_int(text: &str) -> Option<i64> {
    let t = text.trim();
    let b = t.as_bytes();
    for (i, &c) in b.iter().enumerate() {
        if c == b'_'
            && !(i > 0 && b[i - 1].is_ascii_digit() && b.get(i + 1).is_some_and(u8::is_ascii_digit))
        {
            return None;
        }
    }
    let t = t.replace('_', "");
    let digits = t.trim_start_matches(['+', '-']);
    if t.len() - digits.len() > 1
        || digits.is_empty()
        || !digits.bytes().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    t.parse().ok()
}

/// `coordinate(value, latitude)`: `D[,M[,S]]` with an optional N/S/E/W
/// suffix (or a negative degree), minutes/seconds in `[0, 60)`, within
/// ±90/±180.
pub fn coordinate(value: &str, latitude: bool) -> Result<f64, XmpError> {
    let err = |m: &str| XmpError::Value(m.to_owned());
    let value = value.trim().to_uppercase();
    let last = value.chars().last();
    let direction = last.filter(|c| "NSEW".contains(*c));
    let mut body = value.as_str();
    if let Some(d) = direction {
        if !(if latitude { "NS" } else { "EW" }).contains(d) {
            return Err(err("Invalid GPS direction"));
        }
        body = &value[..value.len() - d.len_utf8()];
    }
    let parts = body
        .split(',')
        .map(|p| {
            py_float(p).ok_or_else(|| {
                err(&format!(
                    "could not convert string to float: '{}'",
                    p.trim()
                ))
            })
        })
        .collect::<Result<Vec<f64>, _>>()?;
    if !(1..=3).contains(&parts.len()) || parts[1..].iter().any(|p| !(0.0..60.0).contains(p)) {
        return Err(err("Invalid GPS coordinate"));
    }
    // abs(d) + sum(...): the minutes/seconds are summed from 0 first.
    let mut minutes = 0.0;
    for (i, p) in parts.iter().enumerate().skip(1) {
        minutes += p / 60f64.powi(i as i32);
    }
    let mut number = parts[0].abs() + minutes;
    if matches!(direction, Some('S' | 'W')) || (direction.is_none() && parts[0] < 0.0) {
        number = -number;
    }
    if !number.is_finite() || number.abs() > if latitude { 90.0 } else { 180.0 } {
        return Err(err("GPS coordinate out of range"));
    }
    Ok(number)
}

/// `_set(root, name, content, container)`: removes every attribute and
/// element form of `name`, then (unless `content` is `None`) appends one to
/// the first `rdf:Description`.
pub fn set_value(root: &mut Element, name: &str, content: Option<SetContent<'_>>, container: &str) {
    let key = QName::q(name);
    root.for_each_mut(&mut |e| {
        if e.tag == QName::q("rdf:Description") {
            e.attrs.retain(|(k, _)| *k != key);
            e.children.retain(|c| c.tag != key);
        }
    });
    let Some(content) = content else { return };
    let Some(desc) = root.first_mut(&QName::q("rdf:Description")) else {
        return;
    };
    let node = desc.sub_element(key);
    match content {
        SetContent::Text(t) => node.text = Some(t.to_owned()),
        SetContent::List(items) => {
            let alt = container == "rdf:Alt";
            let bag = node.sub_element(QName::q(container));
            for v in items {
                let item = bag.sub_element(QName::q("rdf:li"));
                item.text = Some(v.clone());
                if alt {
                    item.set(QName::q("xml:lang"), "x-default".into());
                }
            }
        }
    }
}

/// What `_set` writes: an element's text or a container of items.
pub enum SetContent<'a> {
    Text(&'a str),
    List(&'a [String]),
}

/// A fresh `x:xmpmeta/rdf:RDF/rdf:Description[@rdf:about=""]` tree.
pub fn new_tree() -> Element {
    let mut root = Element::new(QName::q("x:xmpmeta"));
    let rdf = root.sub_element(QName::q("rdf:RDF"));
    let desc = rdf.sub_element(QName::q("rdf:Description"));
    desc.set(QName::q("rdf:about"), String::new());
    root
}

/// `atomic_write(path, data)`: a temporary file in the same folder, then
/// replaced into place.
pub fn atomic_write(path: &Path, data: &[u8]) -> Result<(), XmpError> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let mut tmp = tempfile::Builder::new()
        .prefix("tmp")
        .suffix(".xmp.tmp")
        .tempfile_in(dir)?;
    tmp.write_all(data)?;
    tmp.persist(path).map_err(|e| XmpError::Io(e.error))?;
    Ok(())
}

/// `str(path.stat().st_mtime_ns)`.
pub fn mtime_ns(path: &Path) -> Result<String, XmpError> {
    let modified = std::fs::metadata(path)?.modified()?;
    let ns = match modified.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => d.as_nanos() as i128,
        Err(e) => -(e.duration().as_nanos() as i128),
    };
    Ok(ns.to_string())
}

// ---------------------------------------------------------------------------
// Import / export
// ---------------------------------------------------------------------------

/// The `ExifData` columns XMP reads and writes.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct XmpExif {
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub city: Option<String>,
    pub country: Option<String>,
    pub location_set_manually: bool,
    pub extracted: bool,
}

/// The `Media` fields `import_sidecar`/`export_sidecar` use.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct XmpMedia {
    pub path: String,
    pub rating: Option<i64>,
    pub is_favorite: bool,
    pub label: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    /// Tag names, in the media's tag order.
    pub tags: Vec<String>,
    pub exif: Option<XmpExif>,
    pub xmp_state: Option<Map<String, Value>>,
}

/// `import_sidecar(session, media)`: applies the sidecar when it changed
/// since the last import (stamp and path in `xmp_state`). `Ok(false)`
/// without a sidecar or change. On error `media` is left untouched.
pub fn import_sidecar(media: &mut XmpMedia) -> Result<bool, XmpError> {
    let path = sidecar_path(Path::new(&media.path));
    match path.metadata() {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if media
                .xmp_state
                .as_ref()
                .is_some_and(|state| state.contains_key("stamp"))
            {
                // Keep the imported values as local metadata and release sidecar ownership.
                media.xmp_state = Some(Map::from_iter([("sidecar_removed".into(), json!(true))]));
                return Ok(true);
            }
            return Ok(false);
        }
        Err(error) => return Err(error.into()),
    }
    let stamp = mtime_ns(&path)?;
    let path_str = path.to_string_lossy().into_owned();
    let previous = media.xmp_state.clone().unwrap_or_default();
    if previous.get("stamp").and_then(Value::as_str) == Some(stamp.as_str())
        && previous.get("path").and_then(Value::as_str) == Some(path_str.as_str())
    {
        return Ok(false);
    }
    let root = read_tree(&path)?;
    let mut m = media.clone();
    let mut state = Map::new();
    state.insert("stamp".into(), json!(stamp));
    state.insert("path".into(), json!(path_str));
    for (name, key) in [
        ("xmpMM:DocumentID", "document_id"),
        ("xmpMM:OriginalDocumentID", "original_document_id"),
    ] {
        if let Some(v) = values(&root, name).into_iter().next() {
            state.insert(key.into(), json!(v));
        }
    }
    if let Some(derived) = root.descendants(&QName::q("xmpMM:DerivedFrom")).first() {
        for key in ["filePath", "documentID", "originalDocumentID"] {
            let name = QName::q(&format!("stRef:{key}"));
            let lookup = |e: &Element| -> Option<String> {
                e.get(&name)
                    .map(str::to_owned)
                    .filter(|s| !s.is_empty())
                    .or_else(|| e.child(&name).map(|c| c.text.clone().unwrap_or_default()))
                    .filter(|s| !s.is_empty())
            };
            let found = lookup(derived)
                .or_else(|| derived.child(&QName::q("rdf:Description")).and_then(lookup));
            if let Some(found) = found {
                state.insert(format!("derived_{key}"), json!(found));
            }
        }
    }
    for (name, attr) in [
        ("xmp:Label", "label"),
        ("dc:title", "title"),
        ("dc:description", "description"),
    ] {
        let found = values(&root, name);
        if !found.is_empty() || previous.contains_key(attr) {
            let v = found.into_iter().next();
            match attr {
                "label" => m.label = v,
                "title" => m.title = v,
                _ => m.description = v,
            }
            state.insert(attr.into(), json!(true));
        }
    }
    let rating = values(&root, "xmp:Rating");
    if let Some(first) = rating.first() {
        let number = py_int(first).ok_or_else(|| {
            XmpError::Value(format!("invalid literal for int() with base 10: '{first}'"))
        })?;
        if !(-1..=5).contains(&number) {
            return Err(XmpError::Value("XMP rating out of range".into()));
        }
        m.rating = Some(number);
        m.is_favorite = number >= 1;
    } else if previous.get("rating").is_some_and(truthy) {
        m.rating = None;
        m.is_favorite = false;
    }
    state.insert("rating".into(), json!(!rating.is_empty()));

    let mut keywords: std::collections::BTreeSet<String> = values(&root, "dc:subject")
        .into_iter()
        .chain(values(&root, "lr:hierarchicalSubject"))
        .collect();
    keywords.remove("");
    // Remove only tags introduced by the previous sidecar import.
    let old_owned: std::collections::HashSet<String> = previous
        .get("owned_tags")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    m.tags
        .retain(|t| !old_owned.contains(t) || keywords.contains(t));
    let local: std::collections::HashSet<String> = m
        .tags
        .iter()
        .filter(|t| !old_owned.contains(*t))
        .cloned()
        .collect();
    let present: std::collections::HashSet<String> = m.tags.iter().cloned().collect();
    for name in &keywords {
        if !present.contains(name) {
            m.tags.push(name.clone());
        }
    }
    let owned: Vec<&String> = keywords.iter().filter(|k| !local.contains(*k)).collect();
    state.insert("owned_tags".into(), json!(owned));

    let (lat, lon) = (
        values(&root, "exif:GPSLatitude"),
        values(&root, "exif:GPSLongitude"),
    );
    if let (Some(la), Some(lo)) = (lat.first(), lon.first()) {
        let (latitude, longitude) = (coordinate(la, true)?, coordinate(lo, false)?);
        let exif = m.exif.get_or_insert_with(XmpExif::default);
        if (exif.lat, exif.lon) != (Some(latitude), Some(longitude)) {
            exif.city = None;
            exif.country = None;
        }
        exif.lat = Some(latitude);
        exif.lon = Some(longitude);
        exif.location_set_manually = true;
        state.insert("gps".into(), json!([latitude, longitude]));
    } else if let (Some(gps), Some(exif)) =
        (previous.get("gps").filter(|g| truthy(g)), m.exif.as_mut())
    {
        // Python compares numbers by value (`1 == 1.0`).
        let stored = gps
            .as_array()
            .map(|a| a.iter().map(Value::as_f64).collect::<Vec<_>>());
        if stored == Some(vec![exif.lat, exif.lon]) {
            exif.lat = None;
            exif.lon = None;
            exif.city = None;
            exif.country = None;
            exif.location_set_manually = false;
        }
    }
    for (name, attr) in [("photoshop:City", "city"), ("photoshop:Country", "country")] {
        if let Some(v) = values(&root, name).into_iter().next() {
            let exif = m.exif.get_or_insert_with(XmpExif::default);
            if attr == "city" {
                exif.city = Some(v);
            } else {
                exif.country = Some(v);
            }
        }
    }
    m.xmp_state = Some(state);
    *media = m;
    Ok(true)
}

/// Python truthiness of a JSON value.
fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// `ensure_media_path_writable` as a callback: `Err(message)` is Python's
/// `PermissionError`.
pub type EnsureWritable<'a> = &'a dyn Fn(&Path) -> Result<(), String>;

/// `export_sidecar(session, media)`: writes keywords, people, rating,
/// label, title, description and the location into the sidecar, keeping
/// everything else in an existing one (never overwriting a malformed one).
/// `person_names`: the names of the people on the media (faces and manual
/// links). Unchanged bytes are not rewritten.
pub fn export_sidecar(
    media: &mut XmpMedia,
    person_names: &[String],
    ensure_writable: EnsureWritable<'_>,
) -> Result<PathBuf, XmpError> {
    let path = sidecar_path(Path::new(&media.path));
    ensure_writable(Path::new(&media.path)).map_err(XmpError::Permission)?;
    ensure_writable(&path).map_err(XmpError::Permission)?;
    let original = match read_document(&path) {
        Ok(document) => Some(document),
        Err(XmpError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let mut root = original
        .as_ref()
        .map_or_else(new_tree, |(root, _, _)| root.clone());
    let names: Vec<String> = person_names
        .iter()
        .filter(|n| !n.trim().is_empty())
        .cloned()
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let keywords: std::collections::BTreeSet<String> = media.tags.iter().cloned().collect();
    let subject: Vec<String> = keywords
        .iter()
        .cloned()
        .chain(names.iter().cloned())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    set_export_value(
        &mut root,
        "dc:subject",
        Some(SetContent::List(&subject)),
        "rdf:Bag",
    );
    let hierarchical: Vec<String> = keywords
        .iter()
        .filter(|t| t.contains('|'))
        .cloned()
        .chain(names.iter().map(|n| format!("People|{n}")))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    set_export_value(
        &mut root,
        "lr:hierarchicalSubject",
        Some(SetContent::List(&hierarchical)),
        "rdf:Bag",
    );
    set_export_value(
        &mut root,
        "Iptc4xmpExt:PersonInImage",
        Some(SetContent::List(&names)),
        "rdf:Bag",
    );
    let rating = media.rating.unwrap_or(0);
    // F100: a non-favorite keeps its rating (Python wrote `min(0, rating)`,
    // losing the stars; un-favoriting already sets the rating to 0).
    let rating = if media.is_favorite {
        rating.max(1)
    } else {
        rating
    }
    .to_string();
    set_export_value(
        &mut root,
        "xmp:Rating",
        Some(SetContent::Text(&rating)),
        "rdf:Bag",
    );
    set_export_value(
        &mut root,
        "xmp:Label",
        media.label.as_deref().map(SetContent::Text),
        "rdf:Bag",
    );
    for (name, text) in [
        ("dc:title", &media.title),
        ("dc:description", &media.description),
    ] {
        if let Some(text) = text {
            let items = [text.clone()];
            set_export_value(&mut root, name, Some(SetContent::List(&items)), "rdf:Alt");
        }
    }
    if let Some(exif) = &media.exif {
        for (name, value, positive, negative) in [
            ("exif:GPSLatitude", exif.lat, 'N', 'S'),
            ("exif:GPSLongitude", exif.lon, 'E', 'W'),
        ] {
            if let Some(value) = value {
                let degrees = value.abs().trunc();
                let text = format!(
                    "{},{:.10}{}",
                    degrees as i64,
                    (value.abs() - degrees) * 60.0,
                    if value >= 0.0 { positive } else { negative }
                );
                set_export_value(&mut root, name, Some(SetContent::Text(&text)), "rdf:Bag");
            }
        }
        set_export_value(
            &mut root,
            "photoshop:City",
            exif.city.as_deref().map(SetContent::Text),
            "rdf:Bag",
        );
        set_export_value(
            &mut root,
            "photoshop:Country",
            exif.country.as_deref().map(SetContent::Text),
            "rdf:Bag",
        );
    }
    match original {
        Some((before, prefix, suffix)) if before != root => {
            atomic_write(&path, &serialize_document(&root, &prefix, &suffix))?;
        }
        None => atomic_write(&path, &serialize(&root))?,
        Some(_) => {}
    }
    // Do not reimport our own exported people keywords as local tags.
    let mut state = media.xmp_state.clone().unwrap_or_default();
    state.remove("sidecar_removed");
    state.insert("stamp".into(), json!(mtime_ns(&path)?));
    state.insert("path".into(), json!(path.to_string_lossy()));
    media.xmp_state = Some(state);
    Ok(path)
}

/// Compare the exported property in its RDF value form before editing the tree.
fn set_export_value(
    root: &mut Element,
    name: &str,
    content: Option<SetContent<'_>>,
    container: &str,
) {
    let existing = values(root, name);
    let unchanged = match &content {
        None => existing.is_empty(),
        Some(SetContent::Text(text)) => existing == [*text],
        Some(SetContent::List(items)) if container == "rdf:Bag" => {
            let canonical = |values: &[String]| {
                values
                    .iter()
                    .cloned()
                    .collect::<std::collections::BTreeSet<_>>()
            };
            canonical(&existing) == canonical(items)
        }
        Some(SetContent::List(items)) => existing == *items,
    };
    if !unchanged {
        set_value(root, name, content, container);
    }
}

/// `update_exif_gps` for a RAW original: the location goes into the
/// sidecar (`str(lat)`, `str(lon)`), the RAW file is never touched.
pub fn write_gps_sidecar(
    media_path: &Path,
    lat: f64,
    lon: f64,
    ensure_writable: EnsureWritable<'_>,
) -> Result<PathBuf, XmpError> {
    let target = sidecar_path(media_path);
    ensure_writable(&target).map_err(XmpError::Permission)?;
    let original = match read_document(&target) {
        Ok(document) => Some(document),
        Err(XmpError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let mut root = original
        .as_ref()
        .map_or_else(new_tree, |(root, _, _)| root.clone());
    let (lat, lon) = (py_repr_f64(lat), py_repr_f64(lon));
    set_value(
        &mut root,
        "exif:GPSLatitude",
        Some(SetContent::Text(&lat)),
        "rdf:Bag",
    );
    set_value(
        &mut root,
        "exif:GPSLongitude",
        Some(SetContent::Text(&lon)),
        "rdf:Bag",
    );
    let data = match original {
        Some((_, prefix, suffix)) => serialize_document(&root, &prefix, &suffix),
        None => serialize(&root),
    };
    atomic_write(&target, &data)?;
    Ok(target)
}

// ---------------------------------------------------------------------------
// Derivatives
// ---------------------------------------------------------------------------

/// A media row as `link_derivatives` sees it.
#[derive(Debug, Clone)]
pub struct DerivativeMedia {
    pub id: i64,
    pub path: String,
    /// `duration is not None`.
    pub is_video: bool,
    pub xmp_state: Option<Map<String, Value>>,
    pub derived_from_id: Option<i64>,
}

/// One decision of `link_derivatives`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DerivativeLink {
    pub media_id: i64,
    pub derived_from_id: Option<i64>,
    /// `derived_from_id` differs from the stored value.
    pub changed: bool,
}

/// `os.path.normcase(os.path.abspath(path))`.
pub fn path_key(path: &Path) -> String {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    // abspath also folds `..` lexically (Windows' absolute() already does).
    let mut norm = PathBuf::new();
    for c in abs.components() {
        match c {
            std::path::Component::ParentDir => {
                norm.pop();
            }
            std::path::Component::CurDir => {}
            other => norm.push(other),
        }
    }
    let s = norm.to_string_lossy().into_owned();
    if cfg!(windows) {
        s.replace('/', "\\").to_lowercase()
    } else {
        s
    }
}

/// `urllib.parse.unquote` (UTF-8, invalid sequences replaced).
fn unquote(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && b[i + 1].is_ascii_hexdigit()
            && b.get(i + 2).is_some_and(u8::is_ascii_hexdigit)
        {
            out.push(u8::from_str_radix(&s[i + 1..i + 3], 16).expect("hex"));
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `urlparse(source)` for a `file:` URL: its path (the host is dropped).
fn file_url_path(source: &str) -> Option<String> {
    let colon = source.find(':')?;
    if !source[..colon].eq_ignore_ascii_case("file") {
        return None;
    }
    let rest = &source[colon + 1..];
    let path = match rest.strip_prefix("//") {
        Some(after) => after.find('/').map_or("", |p| &after[p..]),
        None => rest,
    };
    // urlparse splits off ";params", "?query" and "#fragment"
    let end = path.find(['?', '#']).unwrap_or(path.len());
    Some(path[..end].to_owned())
}

/// `link_derivatives(session)`: each non-RAW photo is linked to a RAW
/// original by its sidecar's `DerivedFrom` (file path, then document IDs)
/// or, failing that, by the same folder and stem; only when exactly one
/// original matches. Returns every photo's decision; when a photo gets a
/// source, its `duplicatemedia` rows are deleted.
pub fn link_derivatives(items: &[DerivativeMedia]) -> Vec<DerivativeLink> {
    let is_raw = |m: &DerivativeMedia| is_raw_path(Path::new(&m.path));
    let mut by_path: HashMap<String, i64> = HashMap::new();
    let mut by_stem: BTreeMap<(String, String), Vec<i64>> = BTreeMap::new();
    let mut by_id: HashMap<String, Vec<i64>> = HashMap::new();
    let stem_key = |path: &Path| {
        let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
        (
            path_key(parent.unwrap_or(Path::new("."))),
            path.file_stem()
                .map(|s| s.to_string_lossy().to_lowercase())
                .unwrap_or_default(),
        )
    };
    for m in items.iter().filter(|m| is_raw(m)) {
        let path = Path::new(&m.path);
        by_path.insert(path_key(path), m.id);
        by_stem.entry(stem_key(path)).or_default().push(m.id);
        for key in ["document_id", "original_document_id"] {
            if let Some(id) = m
                .xmp_state
                .as_ref()
                .and_then(|s| s.get(key))
                .filter(|v| truthy(v))
                .and_then(Value::as_str)
            {
                by_id.entry(id.to_owned()).or_default().push(m.id);
            }
        }
    }
    let mut out = Vec::new();
    for m in items {
        if is_raw(m) || m.is_video {
            continue;
        }
        let state = m.xmp_state.clone().unwrap_or_default();
        let mut candidates: Vec<i64> = Vec::new();
        if let Some(source) = state
            .get("derived_filePath")
            .filter(|v| truthy(v))
            .and_then(Value::as_str)
        {
            let mut source = match file_url_path(source) {
                Some(p) => unquote(&p),
                None => source.to_owned(),
            };
            let b = source.as_bytes();
            if cfg!(windows) && source.starts_with('/') && b.len() > 2 && b[2] == b':' {
                source.remove(0);
            }
            let mut path = PathBuf::from(&source);
            if !path.is_absolute() {
                path = Path::new(&m.path)
                    .parent()
                    .unwrap_or(Path::new(""))
                    .join(path);
            }
            if let Some(&c) = by_path.get(&path_key(&pathlib(&path))) {
                candidates = vec![c];
            }
        }
        for key in ["derived_documentID", "derived_originalDocumentID"] {
            if candidates.is_empty() {
                candidates = state
                    .get(key)
                    .and_then(Value::as_str)
                    .and_then(|k| by_id.get(k))
                    .cloned()
                    .unwrap_or_default();
            }
        }
        if candidates.is_empty() {
            candidates = by_stem
                .get(&stem_key(Path::new(&m.path)))
                .cloned()
                .unwrap_or_default();
        }
        candidates.sort_unstable();
        candidates.dedup();
        let source = (candidates.len() == 1).then(|| candidates[0]);
        out.push(DerivativeLink {
            media_id: m.id,
            derived_from_id: source,
            changed: m.derived_from_id != source,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    //! Ports of `tests/test_xmp.py`.
    use super::*;

    fn ns_attrs() -> String {
        NS.iter()
            .map(|(p, u)| format!("xmlns:{p}=\"{u}\""))
            .collect::<Vec<_>>()
            .join(" ")
    }

    struct Fixture {
        dir: tempfile::TempDir,
        media: XmpMedia,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("photo.nef");
            std::fs::write(&path, b"original file bytes").unwrap();
            let media = XmpMedia {
                path: path.to_string_lossy().into_owned(),
                ..XmpMedia::default()
            };
            Fixture { dir, media }
        }

        fn write(&self, body: &str) -> PathBuf {
            let path = PathBuf::from(format!("{}.xmp", self.media.path));
            std::fs::write(
                &path,
                format!(
                    "<x:xmpmeta {}><rdf:RDF><rdf:Description>{body}</rdf:Description></rdf:RDF></x:xmpmeta>",
                    ns_attrs()
                ),
            )
            .unwrap();
            path
        }

        fn original(&self) -> Vec<u8> {
            std::fs::read(&self.media.path).unwrap()
        }
    }

    fn writable(_: &Path) -> Result<(), String> {
        Ok(())
    }

    fn bump_mtime(path: &Path) {
        let modified = std::fs::metadata(path).unwrap().modified().unwrap();
        let file = std::fs::File::options().write(true).open(path).unwrap();
        file.set_modified(modified + std::time::Duration::from_millis(1))
            .unwrap();
    }

    #[test]
    fn import_refresh_and_local_tag_ownership() {
        let mut f = Fixture::new();
        f.media.tags.push("local".into());
        let path = f.write(r#"<xmp:Rating>4</xmp:Rating><xmp:Label>Red</xmp:Label><dc:title><rdf:Alt><rdf:li xml:lang="ja">別</rdf:li><rdf:li xml:lang="x-default">Title</rdf:li></rdf:Alt></dc:title><dc:description>Description</dc:description><dc:subject><rdf:Bag><rdf:li>travel</rdf:li></rdf:Bag></dc:subject><lr:hierarchicalSubject><rdf:Bag><rdf:li>Places|Tokyo</rdf:li></rdf:Bag></lr:hierarchicalSubject><exif:GPSLatitude>35,30N</exif:GPSLatitude><exif:GPSLongitude>139,45E</exif:GPSLongitude>"#);
        assert!(import_sidecar(&mut f.media).unwrap());
        let m = &f.media;
        assert!(m.is_favorite);
        assert_eq!(
            (
                m.title.as_deref(),
                m.description.as_deref(),
                m.label.as_deref()
            ),
            (Some("Title"), Some("Description"), Some("Red"))
        );
        let exif = m.exif.as_ref().unwrap();
        assert_eq!((exif.lat, exif.lon), (Some(35.5), Some(139.75)));
        assert_eq!(m.tags, ["local", "Places|Tokyo", "travel"]);
        assert!(!import_sidecar(&mut f.media).unwrap());
        f.write(r#"<xmp:Rating>-1</xmp:Rating><dc:subject><rdf:Bag><rdf:li>new</rdf:li></rdf:Bag></dc:subject>"#);
        bump_mtime(&path);
        assert!(import_sidecar(&mut f.media).unwrap());
        assert!(!f.media.is_favorite);
        assert_eq!(f.media.rating, Some(-1));
        assert_eq!(f.media.title, None);
        assert_eq!(f.media.tags, ["local", "new"]);
    }

    #[test]
    fn export_people_places_preserves_unknown_and_original() {
        let mut f = Fixture::new();
        let original = f.original();
        let path = f.write(r#"<xmp:CreatorTool>Tinge</xmp:CreatorTool><xmpMM:DerivedFrom stRef:documentID="source"/><Iptc4xmpCore:Location>Shibuya</Iptc4xmpCore:Location>"#);
        f.media.is_favorite = true;
        f.media.rating = Some(5);
        f.media.tags.push("landscape".into());
        f.media.exif = Some(XmpExif {
            lat: Some(-35.5),
            lon: Some(139.75),
            city: Some("Tokyo".into()),
            country: Some("Japan".into()),
            ..XmpExif::default()
        });
        let people = ["Alice & Bob".to_owned()];
        export_sidecar(&mut f.media, &people, &writable).unwrap();
        let root = read_tree(&path).unwrap();
        assert_eq!(values(&root, "xmp:CreatorTool"), ["Tinge"]);
        assert!(!root.descendants(&QName::q("xmpMM:DerivedFrom")).is_empty());
        assert!(values(&root, "lr:hierarchicalSubject").contains(&"People|Alice & Bob".into()));
        assert!(values(&root, "dc:subject").contains(&"Alice & Bob".into()));
        assert_eq!(values(&root, "Iptc4xmpExt:PersonInImage"), ["Alice & Bob"]);
        assert_eq!(values(&root, "photoshop:City"), ["Tokyo"]);
        assert_eq!(values(&root, "photoshop:Country"), ["Japan"]);
        assert_eq!(values(&root, "Iptc4xmpCore:Location"), ["Shibuya"]);
        assert_eq!(
            coordinate(&values(&root, "exif:GPSLatitude")[0], true).unwrap(),
            -35.5
        );
        assert_eq!(f.original(), original);
        assert!(!import_sidecar(&mut f.media).unwrap());
        let stamp = std::fs::metadata(&path).unwrap().modified().unwrap();
        export_sidecar(&mut f.media, &people, &writable).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().modified().unwrap(), stamp);
    }

    #[test]
    fn malformed_sidecar_is_never_overwritten() {
        let mut f = Fixture::new();
        let path = PathBuf::from(format!("{}.xmp", f.media.path));
        std::fs::write(&path, b"not XML").unwrap();
        assert!(matches!(
            export_sidecar(&mut f.media, &[], &writable),
            Err(XmpError::Parse(_))
        ));
        assert_eq!(std::fs::read(&path).unwrap(), b"not XML");
    }

    #[test]
    fn read_only_export() {
        let mut f = Fixture::new();
        let read_only = |_: &Path| Err("read-only".to_owned());
        assert!(matches!(
            export_sidecar(&mut f.media, &[], &read_only),
            Err(XmpError::Permission(_))
        ));
        assert!(!Path::new(&format!("{}.xmp", f.media.path)).exists());
    }

    #[test]
    fn attribute_form_and_stem_sidecar() {
        let mut f = Fixture::new();
        let path = f.dir.path().join("photo.xmp");
        std::fs::write(
            &path,
            format!(
                r#"<rdf:RDF xmlns:rdf="{}" xmlns:xmp="{}"><rdf:Description xmp:Rating="-1" xmp:Label="Blue" /></rdf:RDF>"#,
                NS[1].1, NS[2].1
            ),
        )
        .unwrap();
        assert_eq!(sidecar_path(Path::new(&f.media.path)), path);
        import_sidecar(&mut f.media).unwrap();
        assert_eq!(
            (f.media.rating, f.media.label.as_deref()),
            (Some(-1), Some("Blue"))
        );
    }

    #[test]
    fn invalid_gps_rolls_back_entire_import() {
        let mut f = Fixture::new();
        f.write("<xmp:Rating>5</xmp:Rating><exif:GPSLatitude>NaN</exif:GPSLatitude><exif:GPSLongitude>12E</exif:GPSLongitude>");
        assert!(matches!(
            import_sidecar(&mut f.media),
            Err(XmpError::Value(_))
        ));
        assert!(!f.media.is_favorite);
        assert!(f.media.xmp_state.is_none());
    }

    #[test]
    fn gps_formats() {
        for (text, lat, expected) in [
            ("35,30,0N", true, 35.5),
            ("139.75E", false, 139.75),
            ("-12.5", true, -12.5),
            ("0,30W", false, -0.5),
        ] {
            assert_eq!(coordinate(text, lat).unwrap(), expected);
        }
        for text in ["91N", "NaN", "12,60N", "12E"] {
            assert!(coordinate(text, true).is_err(), "{text}");
        }
    }

    #[test]
    fn derivative_linking_and_ambiguity() {
        let dir = tempfile::tempdir().unwrap();
        let item = |id, name: &str, state: Option<Value>| DerivativeMedia {
            id,
            path: dir.path().join(name).to_string_lossy().into_owned(),
            is_video: false,
            xmp_state: state.and_then(|s| s.as_object().cloned()),
            derived_from_id: None,
        };
        let mut items = vec![
            item(1, "photo.nef", None),
            item(2, "photo.jpg", None),
            item(
                3,
                "edited.jpg",
                Some(json!({"derived_filePath": "photo.nef"})),
            ),
        ];
        let links = link_derivatives(&items);
        let get = |links: &[DerivativeLink], id| {
            links
                .iter()
                .find(|l| l.media_id == id)
                .unwrap()
                .derived_from_id
        };
        assert_eq!(get(&links, 2), Some(1));
        assert_eq!(get(&links, 3), Some(1));
        items.push(item(4, "photo.arw", None));
        let links = link_derivatives(&items);
        assert_eq!(get(&links, 2), None);
        assert_eq!(get(&links, 3), Some(1));
    }

    #[test]
    fn legacy_raw_gps_goes_to_sidecar() {
        let f = Fixture::new();
        write_gps_sidecar(Path::new(&f.media.path), 35.5, 139.75, &writable).unwrap();
        assert_eq!(f.original(), b"original file bytes");
        let root = read_tree(&sidecar_path(Path::new(&f.media.path))).unwrap();
        assert_eq!(values(&root, "exif:GPSLatitude"), ["35.5"]);
    }

    #[test]
    fn serializer_preserves_internal_comments() {
        let root = parse(
            b"<a xmlns=\"urn:d\" xmlns:u=\"urn:u\" u:k=\"1&#10;2\">t1<!--c--><b/>t2&lt;z&gt;</a>",
        )
        .unwrap();
        assert_eq!(
            String::from_utf8(serialize(&root)).unwrap(),
            "<?xml version='1.0' encoding='utf-8'?>\n<ns0:a xmlns:ns0=\"urn:d\" xmlns:ns1=\"urn:u\" ns1:k=\"1&#10;2\">t1<!--c--><ns0:b />t2&lt;z&gt;</ns0:a>"
        );
    }

    #[test]
    fn unchanged_export_keeps_packet_and_removal_releases_ownership() {
        let mut f = Fixture::new();
        let path = f.write(r#"<!-- app comment --><xmp:Rating>4</xmp:Rating><dc:subject><rdf:Bag><rdf:li>external</rdf:li></rdf:Bag></dc:subject>"#);
        let xml = std::fs::read_to_string(&path).unwrap();
        let wrapped =
            format!("<?xpacket begin='packet'?>\n{xml}\n<!-- external -->\n<?xpacket end='w'?>");
        std::fs::write(&path, &wrapped).unwrap();
        assert!(import_sidecar(&mut f.media).unwrap());
        let stamp = mtime_ns(&path).unwrap();
        export_sidecar(&mut f.media, &[], &writable).unwrap();
        assert_eq!(mtime_ns(&path).unwrap(), stamp);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), wrapped);
        f.media.is_favorite = false;
        f.media.title = Some("Local title".into());
        export_sidecar(&mut f.media, &[], &writable).unwrap();
        let updated = std::fs::read_to_string(&path).unwrap();
        assert!(updated.starts_with("<?xpacket begin='packet'?>"));
        assert!(updated.ends_with("<!-- external -->\n<?xpacket end='w'?>"));
        assert!(updated.contains("<!-- app comment -->"));
        assert_eq!(
            values(&parse(updated.as_bytes()).unwrap(), "xmp:Rating"),
            ["4"]
        );
        std::fs::remove_file(&path).unwrap();
        assert!(import_sidecar(&mut f.media).unwrap());
        assert_eq!(f.media.tags, ["external"]);
        assert_eq!(
            f.media.xmp_state.as_ref().unwrap().get("sidecar_removed"),
            Some(&json!(true))
        );
        f.write("<xmp:Rating>0</xmp:Rating>");
        assert!(import_sidecar(&mut f.media).unwrap());
        assert_eq!(f.media.tags, ["external"]);
        assert_eq!(f.media.title.as_deref(), Some("Local title"));
    }
}
