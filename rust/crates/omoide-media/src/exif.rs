//! EXIF extraction: the field logic of `app/processors/exif.py`
//! (`_process_image`, `_process_video`, `_to_decimal`, `_parse_iso6709`) and
//! `media_files._read_exif_datetime` / `_parse_video_creation_time`.
//!
//! Images are read with `kamadak-exif` and converted with Pillow's value
//! rules: ASCII with one trailing NUL removed and Latin-1 decoded,
//! rationals as `IFDRational` (`n/0` → NaN, `str()` = Python float repr),
//! single values as scalars, several as tuples, the Exif IFD overriding
//! IFD0. The processor's database side (marker rows, manual locations) is
//! in `omoide-tasks` (P3-6).
//!
//! Fixed here (PLAN.md §16.1): trailing NUL padding is stripped (F94),
//! UTF-8 text is decoded as UTF-8 (F95), a multi-value `ISOSpeedRatings`
//! takes its first value instead of losing the whole record (F96), and a
//! video without a model gets `None`, not `""` (F97).

use std::path::Path;

use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone};
use exif::{Context, Field, In, Tag, Value};
use serde_json::Value as Json;

use crate::pyfmt::py_repr_f64;

/// The `ExifData` columns the processor fills.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ExifRecord {
    pub make: Option<String>,
    pub model: Option<String>,
    /// Naive; for videos the container's wall-clock time with any offset
    /// dropped, as SQLAlchemy stores an aware datetime in SQLite.
    pub timestamp: Option<NaiveDateTime>,
    pub iso: Option<i64>,
    pub exposure_time: Option<String>,
    pub aperture: Option<String>,
    pub focal_length: Option<f64>,
    /// NaN when the file's rational has a zero denominator (SQLite stores
    /// NULL for it, like Python).
    pub lat: Option<f64>,
    pub lon: Option<f64>,
}

/// Parsed EXIF of an image (`img.getexif()`).
pub struct ImageExif(exif::Exif);

/// Reads the EXIF block of an image file's bytes (JPEG, TIFF and
/// TIFF-based RAW, PNG `eXIf`, WebP, HEIF). Lenient like Pillow: what
/// parsed before a non-fatal error is kept.
pub fn read_image_exif(data: &[u8]) -> Option<ImageExif> {
    exif::Reader::new()
        .continue_on_error(true)
        .read_from_container(&mut std::io::Cursor::new(data))
        .or_else(|e| e.distill_partial_result(|_| {}))
        .ok()
        .map(ImageExif)
}

/// `_process_image` for an image file's bytes: the record (all `None`
/// without EXIF), or `None` where Python's extraction fails.
pub fn image_exif_record(data: &[u8]) -> Option<ExifRecord> {
    match read_image_exif(data) {
        Some(exif) => exif.record(),
        None => Some(ExifRecord::default()),
    }
}

/// Reads a file and its EXIF; `None` without readable EXIF.
pub fn read_image_exif_file(path: &Path) -> Option<ImageExif> {
    read_image_exif(&std::fs::read(path).ok()?)
}

/// A Pillow-converted EXIF value.
#[derive(Debug, Clone, PartialEq)]
enum PyVal {
    Str(String),
    Int(i64),
    /// `IFDRational` or a float type.
    Float(f64),
    Tuple(Vec<PyVal>),
}

impl PyVal {
    /// Python truthiness.
    fn truthy(&self) -> bool {
        match self {
            PyVal::Str(s) => !s.is_empty(),
            PyVal::Int(i) => *i != 0,
            PyVal::Float(f) => *f != 0.0,
            PyVal::Tuple(t) => !t.is_empty(),
        }
    }

    /// `float(v)`; tuples raise.
    fn float(&self) -> Option<f64> {
        match self {
            PyVal::Int(i) => Some(*i as f64),
            PyVal::Float(f) => Some(*f),
            PyVal::Str(s) => s.trim().parse().ok(),
            PyVal::Tuple(_) => None,
        }
    }

    /// `str(v)`.
    fn py_str(&self) -> String {
        match self {
            PyVal::Str(s) => s.clone(),
            PyVal::Int(i) => i.to_string(),
            PyVal::Float(f) => py_repr_f64(*f),
            PyVal::Tuple(t) => {
                let items: Vec<String> = t
                    .iter()
                    .map(|v| match v {
                        PyVal::Str(s) => format!("'{s}'"),
                        other => other.py_str(),
                    })
                    .collect();
                if items.len() == 1 {
                    format!("({},)", items[0])
                } else {
                    format!("({})", items.join(", "))
                }
            }
        }
    }
}

/// Text with F94/F95 applied: trailing NULs stripped, UTF-8 bytes decoded
/// as UTF-8, anything else as Latin-1 (Pillow's decoding).
fn text_from_bytes(bytes: &[u8]) -> String {
    let mut end = bytes.len();
    while end > 0 && bytes[end - 1] == 0 {
        end -= 1;
    }
    let bytes = &bytes[..end];
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_owned(),
        Err(_) => bytes.iter().map(|&b| char::from(b)).collect(),
    }
}

/// Pillow's conversion of a field: ASCII → `str`, BYTE/UNDEFINED → bytes
/// (decoded by `_decode_bytes`), numbers → scalar or tuple.
fn py_value(field: &Field) -> PyVal {
    let many = |v: Vec<PyVal>| {
        if v.len() == 1 {
            v.into_iter().next().expect("one")
        } else {
            PyVal::Tuple(v)
        }
    };
    let ratio = |n: f64, d: f64| if d == 0.0 { f64::NAN } else { n / d };
    match &field.value {
        // parse_ascii splits on NUL and drops one trailing empty part, so
        // joining with NUL is Pillow's string minus one trailing NUL.
        Value::Ascii(parts) => PyVal::Str(text_from_bytes(&parts.join(&0u8))),
        Value::Byte(b) | Value::Undefined(b, _) => PyVal::Str(text_from_bytes(b)),
        Value::SByte(v) => many(v.iter().map(|&x| PyVal::Int(x.into())).collect()),
        Value::Short(v) => many(v.iter().map(|&x| PyVal::Int(x.into())).collect()),
        Value::SShort(v) => many(v.iter().map(|&x| PyVal::Int(x.into())).collect()),
        Value::Long(v) => many(v.iter().map(|&x| PyVal::Int(x.into())).collect()),
        Value::SLong(v) => many(v.iter().map(|&x| PyVal::Int(x.into())).collect()),
        Value::Rational(v) => many(
            v.iter()
                .map(|r| PyVal::Float(ratio(f64::from(r.num), f64::from(r.denom))))
                .collect(),
        ),
        Value::SRational(v) => many(
            v.iter()
                .map(|r| PyVal::Float(ratio(f64::from(r.num), f64::from(r.denom))))
                .collect(),
        ),
        Value::Float(v) => many(v.iter().map(|&x| PyVal::Float(x.into())).collect()),
        Value::Double(v) => many(v.iter().map(|&x| PyVal::Float(x)).collect()),
        Value::Unknown(..) => PyVal::Tuple(Vec::new()),
    }
}

impl ImageExif {
    /// The named-tag dict of `_read_image_exif`: Exif IFD values override
    /// IFD0 ones with the same tag number.
    fn named(&self, number: u16) -> Option<PyVal> {
        let find = |ctx: Context| {
            self.0
                .get_field(Tag(ctx, number), In::PRIMARY)
                .map(py_value)
        };
        find(Context::Exif).or_else(|| find(Context::Tiff))
    }

    fn gps(&self, number: u16) -> Option<PyVal> {
        self.0
            .get_field(Tag(Context::Gps, number), In::PRIMARY)
            .map(py_value)
    }

    /// `_read_exif_datetime`: Exif IFD `DateTimeOriginal`, else IFD0
    /// `DateTime` (truthy values only).
    pub fn datetime_text(&self) -> Option<String> {
        let original = self
            .0
            .get_field(Tag::DateTimeOriginal, In::PRIMARY)
            .map(py_value);
        let value = original.filter(PyVal::truthy).or_else(|| {
            self.0
                .get_field(Tag::DateTime, In::PRIMARY)
                .map(py_value)
                .filter(PyVal::truthy)
        })?;
        Some(value.py_str())
    }

    /// `ExifProcessor._process_image` without the database: the record, or
    /// `None` where Python logs "EXIF FAILED" and adds nothing.
    pub fn record(&self) -> Option<ExifRecord> {
        let text = |v: Option<PyVal>| v.map(|v| v.py_str());
        let make = text(self.named(Tag::Make.number()));
        let model = text(self.named(Tag::Model.number()));
        let dt = self
            .named(Tag::DateTimeOriginal.number())
            .filter(PyVal::truthy)
            .or_else(|| self.named(Tag::DateTime.number()).filter(PyVal::truthy));
        let timestamp = dt.and_then(|v| parse_exif_datetime(&v.py_str()));

        // F96: a tuple takes its first value (Python: int(tuple) raised).
        let iso = match self.named(Tag::PhotographicSensitivity.number()) {
            Some(PyVal::Tuple(t)) => t.into_iter().next(),
            other => other,
        };
        let iso = match iso {
            Some(v) if v.truthy() => Some(v.float().map(|f| f.trunc() as i64)?),
            _ => None,
        };
        let exposure_time = self
            .named(Tag::ExposureTime.number())
            .filter(PyVal::truthy)
            .map(|v| v.py_str());
        let aperture = match self.named(Tag::FNumber.number()).filter(PyVal::truthy) {
            Some(v) => Some(format!("F{}", py_fixed1(v.float()?))),
            None => None,
        };
        let focal_length = match self
            .named(Tag::FocalLengthIn35mmFilm.number())
            .filter(PyVal::truthy)
        {
            Some(v) => Some(v.float()?),
            None => None,
        };

        let coord = |value: u16, reference: u16| -> Result<Option<f64>, ()> {
            match (self.gps(value), self.gps(reference)) {
                (Some(v), Some(r)) if v.truthy() && r.truthy() => to_decimal(&v, &r).map(Some),
                _ => Ok(None),
            }
        };
        let lat = coord(Tag::GPSLatitude.number(), Tag::GPSLatitudeRef.number()).ok()?;
        let lon = coord(Tag::GPSLongitude.number(), Tag::GPSLongitudeRef.number()).ok()?;
        Some(ExifRecord {
            make,
            model,
            timestamp,
            iso,
            exposure_time,
            aperture,
            focal_length,
            lat,
            lon,
        })
    }
}

/// `f"{x:.1f}"` (Python spells NaN/infinity `nan`/`inf`).
fn py_fixed1(x: f64) -> String {
    if x.is_nan() {
        "nan".into()
    } else if x.is_infinite() {
        if x > 0.0 { "inf" } else { "-inf" }.into()
    } else {
        format!("{x:.1}")
    }
}

/// `_to_decimal(coord, ref)`: exactly three parts (`d, m, s = coord`, else
/// Python raises and the record is lost); negative unless the reference is
/// exactly `N` or `E`.
fn to_decimal(coord: &PyVal, reference: &PyVal) -> Result<f64, ()> {
    let PyVal::Tuple(parts) = coord else {
        return Err(());
    };
    let [d, m, s] = parts.as_slice() else {
        return Err(());
    };
    let (d, m, s) = (
        d.float().ok_or(())?,
        m.float().ok_or(())?,
        s.float().ok_or(())?,
    );
    let dec = d + m / 60.0 + s / 3600.0;
    let positive = matches!(reference, PyVal::Str(r) if r == "N" || r == "E");
    Ok(if positive { dec } else { -dec })
}

/// `datetime.strptime(value, "%Y:%m:%d %H:%M:%S")`: four-digit year, one or
/// two digits for the other fields, nothing else around.
pub fn parse_exif_datetime(value: &str) -> Option<NaiveDateTime> {
    let (date, time) = value.split_once(' ')?;
    let num = |s: &str, min: usize, max: usize| -> Option<u32> {
        (s.len() >= min && s.len() <= max && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse().ok())
            .flatten()
    };
    let mut d = date.split(':');
    let (y, mo, da) = (d.next()?, d.next()?, d.next()?);
    let mut t = time.split(':');
    let (h, mi, se) = (t.next()?, t.next()?, t.next()?);
    if d.next().is_some() || t.next().is_some() {
        return None;
    }
    let year = num(y, 4, 4)?;
    let date = NaiveDate::from_ymd_opt(year as i32, num(mo, 1, 2)?, num(da, 1, 2)?)?;
    if year < 1 {
        return None;
    }
    let time = NaiveTime::from_hms_opt(num(h, 1, 2)?, num(mi, 1, 2)?, num(se, 1, 2)?)?;
    Some(date.and_time(time))
}

/// `_parse_iso6709`: `±lat±lon` at the start of the value.
pub fn parse_iso6709(value: &str) -> (Option<f64>, Option<f64>) {
    let s = value.trim();
    let number = |s: &str| -> Option<usize> {
        // [+-]\d+(\.\d+)?
        let b = s.as_bytes();
        if !matches!(b.first(), Some(b'+' | b'-')) {
            return None;
        }
        let mut i = 1;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == 1 {
            return None;
        }
        if i + 1 < b.len() && b[i] == b'.' && b[i + 1].is_ascii_digit() {
            i += 1;
            while i < b.len() && b[i].is_ascii_digit() {
                i += 1;
            }
        }
        Some(i)
    };
    let Some(a) = number(s) else {
        return (None, None);
    };
    let Some(b) = number(&s[a..]) else {
        return (None, None);
    };
    match (s[..a].parse::<f64>(), s[a..a + b].parse::<f64>()) {
        (Ok(lat), Ok(lon)) => (Some(lat), Some(lon)),
        _ => (None, None),
    }
}

/// The subset of `dateutil.parser.parse` container tags use: an ISO date,
/// optionally `T`/space and a time with fractions, optionally `Z` or a
/// `±HH[:]MM` offset. Returns the wall-clock time and the offset.
pub fn parse_container_datetime(value: &str) -> Option<(NaiveDateTime, Option<i32>)> {
    let s = value.trim();
    let (body, offset) = if let Some(b) = s.strip_suffix('Z').or_else(|| s.strip_suffix('z')) {
        (b, Some(0))
    } else if let Some(pos) = s.rfind(['+', '-']).filter(|&p| p > 10) {
        let off = &s[pos + 1..];
        let digits: String = off.chars().filter(|c| *c != ':').collect();
        if digits.len() != 4 && digits.len() != 2 || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let h: i32 = digits[..2].parse().ok()?;
        let m: i32 = if digits.len() == 4 {
            digits[2..].parse().ok()?
        } else {
            0
        };
        let sign = if &s[pos..=pos] == "-" { -1 } else { 1 };
        (&s[..pos], Some(sign * (h * 3600 + m * 60)))
    } else {
        (s, None)
    };
    let naive = [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M",
    ]
    .iter()
    .find_map(|f| NaiveDateTime::parse_from_str(body, f).ok())
    .or_else(|| {
        NaiveDate::parse_from_str(body, "%Y-%m-%d")
            .ok()
            .map(|d| d.and_time(NaiveTime::MIN))
    })?;
    Some((naive, offset))
}

/// `media_files._parse_video_creation_time`: aware times converted to local
/// time, naive ones kept; dates before 1980 are placeholders (`None`).
pub fn parse_video_creation_time(value: &str) -> Option<NaiveDateTime> {
    let (naive, offset) = parse_container_datetime(value)?;
    let local = match offset {
        Some(seconds) => {
            let tz = chrono::FixedOffset::east_opt(seconds)?;
            let aware: DateTime<chrono::FixedOffset> = tz.from_local_datetime(&naive).single()?;
            aware.with_timezone(&Local).naive_local()
        }
        None => naive,
    };
    (chrono::Datelike::year(&local) >= 1980).then_some(local)
}

/// `ExifProcessor._process_video` on ffprobe's JSON (`ffmpeg.probe`):
/// `None` when the container has no tags or the creation time doesn't
/// parse (Python adds nothing, leaving the marker row).
pub fn video_exif_record(probe: &Json) -> Option<ExifRecord> {
    let tags = probe.pointer("/format/tags")?.as_object()?;
    if tags.is_empty() {
        return None;
    }
    let tag = |k: &str| tags.get(k).and_then(Json::as_str).unwrap_or("");
    let location = Some(tag("location"))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| tag("com.apple.quicktime.location.ISO6709"));
    let (lat, lon) = if location.is_empty() {
        (None, None)
    } else {
        parse_iso6709(location)
    };
    let timestamp = match tag("creation_time") {
        "" => None,
        // SQLAlchemy drops the offset when storing; keep the wall clock.
        t => Some(parse_container_datetime(t)?.0),
    };
    let model = format!(
        "{}{}",
        tag("com.android.manufacturer"),
        tag("com.android.model").trim()
    );
    let model = if model.is_empty() {
        tag("com.apple.quicktime.model").trim().to_owned()
    } else {
        model
    };
    Some(ExifRecord {
        // F97: Python stored "" for every video without a model
        model: (!model.is_empty()).then_some(model),
        timestamp,
        lat,
        lon,
        ..ExifRecord::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exif_dates_like_strptime() {
        let dt = |s| parse_exif_datetime(s).map(|d| d.to_string());
        assert_eq!(
            dt("2022:03:04 05:06:07").as_deref(),
            Some("2022-03-04 05:06:07")
        );
        assert_eq!(dt("2022:3:4 5:6:7").as_deref(), Some("2022-03-04 05:06:07"));
        assert_eq!(dt("0000:00:00 00:00:00"), None);
        assert_eq!(dt("    :  :     :  :  "), None);
        assert_eq!(dt("2022:03:04 05:06:07 "), None);
        assert_eq!(dt("22:03:04 05:06:07"), None);
    }

    #[test]
    fn iso6709() {
        assert_eq!(
            parse_iso6709("+52.5200+013.4050+034.000/"),
            (Some(52.52), Some(13.405))
        );
        assert_eq!(parse_iso6709(" -33+151/"), (Some(-33.0), Some(151.0)));
        assert_eq!(parse_iso6709("somewhere"), (None, None));
        assert_eq!(parse_iso6709("+52.+13"), (None, None));
    }

    #[test]
    fn container_dates() {
        let p = |s| parse_container_datetime(s).map(|(d, o)| (d.to_string(), o));
        assert_eq!(
            p("2024-05-01T12:34:56.000000Z"),
            Some(("2024-05-01 12:34:56".into(), Some(0)))
        );
        assert_eq!(
            p("2023-12-24T20:00:00+0100"),
            Some(("2023-12-24 20:00:00".into(), Some(3600)))
        );
        assert_eq!(
            p("2022-06-01 08:00:00"),
            Some(("2022-06-01 08:00:00".into(), None))
        );
        assert_eq!(p("garbage"), None);
    }

    #[test]
    fn text_decoding_fixes() {
        assert_eq!(text_from_bytes(b"Canon\0\0"), "Canon");
        assert_eq!(text_from_bytes("Café".as_bytes()), "Café");
        assert_eq!(text_from_bytes(b"Caf\xe9"), "Café");
        assert_eq!(text_from_bytes(b"A\0B"), "A\0B");
    }
}
