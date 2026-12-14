//! P3-5: EXIF extraction against Python (`out/exif/exif.json` from
//! `dump_exif_fixtures.py`): every manifest item plus crafted `extras/`
//! (JPEG/PNG/WebP EXIF edge cases, MP4 container tags).
//!
//! The record is compared with Python's `fixed` record (Python with the
//! port's F94–F99 fixes patched in); the taken date (`_read_exif_datetime`
//! / `_parse_video_creation_time`) with `taken_fixed` (Python as is, except
//! RAW files read their own EXIF, F99). All fields must be
//! equal, except that camera names end at their first NUL (F360).
//!
//! `cargo test -p parity --release --test exif -- --ignored --nocapture`.

use std::path::Path;

use chrono::NaiveDateTime;
use omoide_media::exif::{
    ExifRecord, image_exif_record, parse_video_creation_time, read_image_exif, video_exif_record,
};
use omoide_media::probe::{FFPROBE_TIMEOUT, ffprobe_json};
use parity::fixtures_dir;
use serde_json::{Value, json};

/// Python's `datetime.isoformat()` for a naive value.
fn iso(dt: &NaiveDateTime) -> String {
    let base = dt.format("%Y-%m-%dT%H:%M:%S").to_string();
    let micros = dt.and_utc().timestamp_subsec_micros();
    if micros == 0 {
        base
    } else {
        format!("{base}.{micros:06}")
    }
}

fn num(v: Option<f64>) -> Value {
    match v {
        Some(f) if f.is_nan() => json!("nan"),
        Some(f) => json!(f),
        None => Value::Null,
    }
}

fn to_json(r: &ExifRecord) -> Value {
    json!({
        "make": r.make, "model": r.model,
        "timestamp": r.timestamp.as_ref().map(iso),
        "iso": r.iso, "exposure_time": r.exposure_time, "aperture": r.aperture,
        "focal_length": num(r.focal_length), "lat": num(r.lat), "lon": num(r.lon),
    })
}

/// Python's record without `timestamp_tz`, the aware timestamp reduced to
/// its wall clock (what SQLAlchemy stores).
fn want_json(v: &Value) -> Value {
    let Some(obj) = v.as_object() else {
        return Value::Null;
    };
    let mut obj = obj.clone();
    obj.remove("timestamp_tz");
    // F360: camera names end at their first NUL (Pillow keeps the rest).
    for key in ["make", "model"] {
        if let Some(Value::String(s)) = obj.get(key).cloned() {
            let cut = s
                .split('\0')
                .next()
                .unwrap_or_default()
                .trim_end()
                .to_owned();
            obj.insert(
                key.into(),
                if cut.is_empty() {
                    Value::Null
                } else {
                    json!(cut)
                },
            );
        }
    }
    if let Some(Value::String(ts)) = obj.get("timestamp").cloned() {
        let wall = ts
            .find(['+', 'Z'])
            .or_else(|| ts.rfind('-').filter(|&p| p > 10))
            .map_or(ts.as_str(), |p| &ts[..p]);
        obj.insert("timestamp".into(), json!(wall));
    }
    Value::Object(obj)
}

#[test]
#[ignore = "reads every fixture item; run with --ignored"]
fn exif_matches_python() {
    let Some(root) = fixtures_dir() else { return };
    let Ok(text) = std::fs::read_to_string(root.join("out/exif/exif.json")) else {
        eprintln!("SKIP: out/exif/exif.json missing");
        return;
    };
    let want: Value = serde_json::from_str(&text).unwrap();
    let mut failures = Vec::new();
    let (mut records, mut with_data) = (0, 0);
    for (id, row) in want["items"].as_object().unwrap() {
        let path = Path::new(row["path"].as_str().unwrap());
        let is_image = row["kind"] == "image"
            && path
                .extension()
                .is_some_and(|e| !e.eq_ignore_ascii_case("gif"));
        let (got, taken) = if is_image {
            let data = std::fs::read(path).unwrap();
            let taken = read_image_exif(&data).and_then(|e| e.datetime_text());
            (image_exif_record(&data), taken)
        } else {
            let probe = ffprobe_json(path, FFPROBE_TIMEOUT);
            let record = probe.as_ref().and_then(video_exif_record);
            let taken = probe
                .as_ref()
                .and_then(|p| {
                    p.pointer("/format/tags/creation_time")?
                        .as_str()
                        .map(str::to_owned)
                })
                .and_then(|t| parse_video_creation_time(&t))
                .map(|d| iso(&d));
            (record, taken)
        };
        let got_json = got.as_ref().map_or(Value::Null, to_json);
        let want_rec = want_json(&row["fixed"]);
        records += 1;
        if got
            .as_ref()
            .is_some_and(|r| r.make.is_some() || r.timestamp.is_some())
        {
            with_data += 1;
        }
        if got_json != want_rec {
            failures.push(format!(
                "{id}: record\n    got  {got_json}\n    want {want_rec}"
            ));
        }
        if taken.as_deref() != row["taken_fixed"].as_str() {
            failures.push(format!("{id}: taken {taken:?} vs {}", row["taken_fixed"]));
        }
    }
    println!(
        "{records} records compared ({with_data} with camera data), {} differences",
        failures.len()
    );
    for f in &failures {
        println!("  {f}");
    }
    assert!(failures.is_empty());
}
