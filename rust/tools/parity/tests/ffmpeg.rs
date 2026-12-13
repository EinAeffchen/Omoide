//! P3-1: ffmpeg discovery, hardware encoder choice and ffprobe JSON match
//! Python on this machine (`out/ffmpeg/ffmpeg.json`, from
//! `scripts/rust_port/dump_ffmpeg_fixtures.py`).
//!
//! `cargo test -p parity --test ffmpeg`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use omoide_media::accel::{self, AccelConfig};
use omoide_media::ffmpeg::ensure_ffmpeg_available;
use omoide_media::probe::{FFPROBE_TIMEOUT, ffprobe_json};
use parity::{MediaKind, fixtures_dir, load_manifest};
use serde_json::Value;

fn reference() -> Option<(PathBuf, Value)> {
    let root = fixtures_dir()?;
    let path = root.join("out/ffmpeg/ffmpeg.json");
    let Ok(text) = std::fs::read_to_string(&path) else {
        eprintln!("SKIP: {} missing", path.display());
        return None;
    };
    Some((root, serde_json::from_str(&text).unwrap()))
}

fn accel_config(v: &Value) -> AccelConfig {
    AccelConfig {
        hwaccel_args: v["hwaccel_args"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a.as_str().unwrap().to_owned())
            .collect(),
        video_encoder: v["video_encoder"].as_str().map(str::to_owned),
    }
}

fn strings(v: &Value) -> BTreeSet<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn discovery_and_accel_match_python() {
    let Some((_, want)) = reference() else { return };
    let data_dir = tempfile::tempdir().unwrap();
    let ffmpeg = ensure_ffmpeg_available(None, data_dir.path()).expect("ffmpeg");
    assert_eq!(
        Some(ffmpeg.to_string_lossy().as_ref()),
        want["ffmpeg"].as_str()
    );

    let query = |arg: &str| {
        omoide_media::process::run_silent(
            &ffmpeg,
            ["-hide_banner", "-loglevel", "error", arg],
            std::time::Duration::from_secs(8),
        )
        .unwrap()
        .stdout
    };
    assert_eq!(
        accel::parse_encoders(&query("-encoders")),
        strings(&want["encoders"])
    );
    assert_eq!(
        accel::parse_hwaccels(&query("-hwaccels")),
        strings(&want["hwaccels"])
    );

    let gpu = accel::get_ffmpeg_accel_config(true, || Some(ffmpeg.clone()));
    let cpu = accel::get_ffmpeg_accel_config(false, || Some(ffmpeg.clone()));
    eprintln!("accel: gpu {gpu:?}, cpu {cpu:?}");
    let want_gpu = accel_config(&want["accel"]["gpu"]);
    match (&want_gpu.video_encoder, &gpu.video_encoder) {
        // F80: Python probes 16×16, below NVENC's minimum frame size, so it
        // can miss an encoder that Rust's 256×256 probe accepts.
        (None, Some(encoder)) => {
            assert!(strings(&want["encoders"]).contains(encoder), "{encoder}")
        }
        _ => assert_eq!(gpu, want_gpu),
    }
    assert_eq!(cpu, accel_config(&want["accel"]["cpu"]));
}

#[test]
fn ffprobe_json_matches_python() {
    let Some((root, want)) = reference() else {
        return;
    };
    let mut checked = 0;
    for item in load_manifest(&root).unwrap() {
        if item.kind != MediaKind::Video {
            continue;
        }
        let got = ffprobe_json(Path::new(&item.path), FFPROBE_TIMEOUT);
        assert_eq!(got.as_ref(), Some(&want["probe"][&item.id]), "{}", item.id);
        checked += 1;
    }
    assert_eq!(checked, want["probe"].as_object().unwrap().len());
    // A file ffprobe can't read gives None, like Python.
    let bogus = tempfile::NamedTempFile::new().unwrap();
    assert_eq!(ffprobe_json(bogus.path(), FFPROBE_TIMEOUT), None);
}
