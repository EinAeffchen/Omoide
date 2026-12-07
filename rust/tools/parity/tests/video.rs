//! P3-4: video frame info, scene detection (keyframe pass and PySceneDetect
//! full-decode fallback), `split_video` / `_split_by_frames` frames and
//! thumbnails and the video pHash, against Python on the synthetic fixture
//! videos (`out/scenes/scenes.json` and `out/phash/phash.json` from
//! `dump_parity_fixtures.py`, `out/video/` from `dump_video_fixtures.py`).
//!
//! Scene bounds must be identical (same frame numbers). Frames: §5.2 target
//! mean abs diff ≤ 0.5 and max ≤ 8; the numbers are printed. Video pHash:
//! Hamming ≤ 2 (§5.7).
//!
//! `cargo test -p parity --release --test video -- --ignored --nocapture --test-threads=1`.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use image::RgbImage;
use omoide_media::decode::decode_jpeg_color;
use omoide_media::ffmpeg::ensure_ffmpeg_available;
use omoide_media::probe::{FFPROBE_TIMEOUT, ffprobe_json};
use omoide_media::video::{
    self, TimecodePair, VideoScene, VideoSettings, container_info, video_frame_info,
};
use omoide_ml::phash;
use parity::{MediaItem, MediaKind, fixtures_dir, load_manifest};
use serde_json::Value;

struct Fixture {
    root: PathBuf,
    ffmpeg: PathBuf,
    scenes: Value,
    video: Value,
    phash: Value,
    videos: Vec<MediaItem>,
    _data_dir: tempfile::TempDir,
}

fn fixture() -> Option<Fixture> {
    let root = fixtures_dir()?;
    let read = |rel: &str| -> Option<Value> {
        let path = root.join(rel);
        match std::fs::read_to_string(&path) {
            Ok(text) => Some(serde_json::from_str(&text).unwrap()),
            Err(_) => {
                eprintln!("SKIP: {} missing", path.display());
                None
            }
        }
    };
    let scenes = read("out/scenes/scenes.json")?;
    let video = read("out/video/video.json")?;
    let phash = read("out/phash/phash.json")?;
    let data_dir = tempfile::tempdir().unwrap();
    let ffmpeg = ensure_ffmpeg_available(None, data_dir.path()).expect("ffmpeg");
    let videos = load_manifest(&root)
        .unwrap()
        .into_iter()
        .filter(|i| i.kind == MediaKind::Video)
        .collect();
    Some(Fixture {
        root,
        ffmpeg,
        scenes,
        video,
        phash,
        videos,
        _data_dir: data_dir,
    })
}

fn media_duration(path: &Path) -> Option<f64> {
    let probe = ffprobe_json(path, FFPROBE_TIMEOUT)?;
    let d = probe
        .pointer("/format/duration")?
        .as_str()?
        .parse::<f64>()
        .ok()?;
    (d != 0.0).then_some(d)
}

fn seconds(scenes: &[TimecodePair]) -> Vec<[f64; 2]> {
    scenes
        .iter()
        .map(|(a, b)| [a.seconds(), b.seconds()])
        .collect()
}

fn want_pairs(v: &Value) -> Option<Vec<[f64; 2]>> {
    v.as_array().map(|a| {
        a.iter()
            .map(|p| [p[0].as_f64().unwrap(), p[1].as_f64().unwrap()])
            .collect()
    })
}

fn same_pairs(got: &[[f64; 2]], want: &[[f64; 2]]) -> bool {
    got.len() == want.len()
        && got
            .iter()
            .zip(want)
            .all(|(g, w)| (g[0] - w[0]).abs() < 1e-9 && (g[1] - w[1]).abs() < 1e-9)
}

#[test]
#[ignore = "decodes the fixture videos; run with --ignored"]
fn scene_detection_matches_python() {
    let Some(fx) = fixture() else { return };
    let mut failures = Vec::new();
    for item in &fx.videos {
        let want = &fx.scenes[&item.id];
        let duration = media_duration(&item.path);
        let info = container_info(ffprobe_json(&item.path, FFPROBE_TIMEOUT).as_ref());
        let (total, fps) = video_frame_info(info, duration);
        println!(
            "{}: {total} frames @ {fps} fps, duration {duration:?}",
            item.id
        );
        if total != want["total_frames"].as_i64().unwrap() || fps != want["fps"].as_f64().unwrap() {
            failures.push(format!(
                "{}: frame info ({total}, {fps}) vs ({}, {})",
                item.id, want["total_frames"], want["fps"]
            ));
        }
        let video_want = &fx.video["videos"][&item.id];
        let fi = &video_want["frame_info"];
        assert_eq!(fi["total_frames"].as_i64(), Some(total), "{}", item.id);

        let d = duration.unwrap_or(0.0);
        let key = video::detect_scenes_from_keyframes(&fx.ffmpeg, &item.path, fps, d)
            .map(|s| seconds(&s));
        let key_want = want_pairs(&want["keyframe_scenes"]);
        println!("  keyframes: {key:?}");
        if key.is_some() != key_want.is_some()
            || key
                .as_ref()
                .zip(key_want.as_ref())
                .is_some_and(|(g, w)| !same_pairs(g, w))
        {
            failures.push(format!(
                "{}: keyframe scenes {key:?} vs {key_want:?}",
                item.id
            ));
        }

        // Rust fixes F85, so it is compared with Python + the same fix
        // (`fixed`); the unfixed results are only reported when they differ.
        let fixed = &video_want["fixed"];
        for (skip, want_v, python) in [
            (
                2,
                &fixed["full_decode_scenes"]["2"],
                &want["full_decode_scenes_frame_skip_2"],
            ),
            (
                0,
                &fixed["full_decode_scenes"]["0"],
                &video_want["full_decode_scenes_frame_skip_0"],
            ),
        ] {
            if want_v != python {
                println!("  skip {skip}: unfixed Python differs (F85): {python}");
            }
            let started = std::time::Instant::now();
            let got = seconds(
                &video::detect_scenes_full_decode(&fx.ffmpeg, &item.path, info.fps, skip).unwrap(),
            );
            println!(
                "  full decode skip {skip}: {got:?} ({:.1}s)",
                started.elapsed().as_secs_f64()
            );
            let want_v = want_pairs(want_v).unwrap();
            if !same_pairs(&got, &want_v) {
                failures.push(format!(
                    "{}: full decode (skip {skip}) {got:?} vs {want_v:?}",
                    item.id
                ));
            }
        }

        let chosen =
            seconds(&video::detect_video_scenes(&fx.ffmpeg, &item.path, duration, 2).unwrap());
        let chosen_want = want_pairs(&fixed["detect_video_scenes"]).unwrap();
        if !same_pairs(&chosen, &chosen_want) {
            failures.push(format!(
                "{}: detect_video_scenes {chosen:?} vs {chosen_want:?}",
                item.id
            ));
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// Thumbnails land in a temp dir as `{idx}.jpg`.
fn run_split(
    fx: &Fixture,
    item: &MediaItem,
    dir: &Path,
    f: impl FnOnce(&(dyn Fn(usize, &[u8]) -> String + Sync)) -> Vec<VideoScene>,
) -> (Vec<VideoScene>, Vec<(usize, Vec<u8>)>) {
    let written: Mutex<Vec<(usize, Vec<u8>)>> = Mutex::new(Vec::new());
    let save = |idx: usize, jpeg: &[u8]| {
        written.lock().unwrap().push((idx, jpeg.to_vec()));
        let name = format!("{}_frame_{idx}.jpg", item.id);
        std::fs::write(dir.join(&name), jpeg).unwrap();
        name
    };
    let _ = fx;
    let scenes = f(&save);
    let mut w = written.into_inner().unwrap();
    w.sort_by_key(|(i, _)| *i);
    (scenes, w)
}

fn diff(a: &RgbImage, b: &RgbImage) -> (f64, u8) {
    let mut sum = 0u64;
    let mut max = 0u8;
    for (x, y) in a.as_raw().iter().zip(b.as_raw()) {
        let d = x.abs_diff(*y);
        sum += u64::from(d);
        max = max.max(d);
    }
    (sum as f64 / a.as_raw().len() as f64, max)
}

#[test]
#[ignore = "decodes the fixture videos; run with --ignored"]
fn split_frames_match_python() {
    let Some(fx) = fixture() else { return };
    let settings = &fx.video["settings"];
    let settings = VideoSettings {
        auto_scene_detection: settings["auto_scene_detection"].as_bool().unwrap(),
        max_frames_per_video: settings["max_frames_per_video"].as_i64().unwrap(),
        scene_detection_frame_skip: settings["scene_detection_frame_skip"].as_i64().unwrap(),
    };
    let out = fx.root.join("out/video");
    let mut failures = Vec::new();
    let (mut frames, mut exact, mut worst_mean, mut worst_max) = (0, 0, 0.0f64, 0u8);
    let (mut thumbs, mut thumb_bytes_equal, mut thumb_worst_mean, mut thumb_worst_max) =
        (0, 0, 0.0f64, 0u8);
    for item in &fx.videos {
        let want = &fx.video["videos"][&item.id];
        let duration = media_duration(&item.path);
        let tmp = tempfile::tempdir().unwrap();

        let started = std::time::Instant::now();
        let (got, written) = run_split(&fx, item, tmp.path(), |save| {
            video::split_by_frames(
                &fx.ffmpeg,
                &item.path,
                duration,
                settings.max_frames_per_video,
                save,
            )
        });
        let elapsed = started.elapsed().as_secs_f64();
        let rows = want["split_by_frames"].as_array().unwrap();
        println!(
            "{}: split_by_frames {} scenes ({elapsed:.2}s), Python {}",
            item.id,
            got.len(),
            rows.len()
        );
        if got.len() != rows.len() {
            failures.push(format!(
                "{}: split_by_frames {} vs {} scenes",
                item.id,
                got.len(),
                rows.len()
            ));
            continue;
        }
        for (n, (scene, row)) in got.iter().zip(rows).enumerate() {
            let tag = format!("{} #{n}", item.id);
            let (ws, we) = (row["start"].as_f64().unwrap(), row["end"].as_f64().unwrap());
            if scene.start_time != ws || scene.end_time != we {
                failures.push(format!(
                    "{tag}: {}..{} vs {ws}..{we}",
                    scene.start_time, scene.end_time
                ));
            }
            if scene.thumbnail_path != row["thumbnail"].as_str().unwrap() {
                failures.push(format!(
                    "{tag}: thumbnail {} vs {}",
                    scene.thumbnail_path, row["thumbnail"]
                ));
            }
            let npy: ndarray::Array3<u8> =
                ndarray_npy::read_npy(out.join(format!("{}_frames_{n}.npy", item.id))).unwrap();
            let (h, w, _) = npy.dim();
            let want_rgb =
                RgbImage::from_raw(w as u32, h as u32, npy.into_raw_vec_and_offset().0).unwrap();
            if scene.frame.dimensions() != want_rgb.dimensions() {
                failures.push(format!(
                    "{tag}: frame {:?} vs {:?}",
                    scene.frame.dimensions(),
                    want_rgb.dimensions()
                ));
                continue;
            }
            let (mean, max) = diff(&scene.frame, &want_rgb);
            frames += 1;
            exact += usize::from(max == 0);
            worst_mean = worst_mean.max(mean);
            worst_max = worst_max.max(max);
            if mean > 0.5 || max > 8 {
                failures.push(format!("{tag}: frame mean {mean:.3} max {max}"));
            }

            // The thumbnail of this scene's timestamp index.
            let idx: usize = scene
                .thumbnail_path
                .rsplit('_')
                .next()
                .and_then(|s| s.strip_suffix(".jpg"))
                .and_then(|s| s.parse().ok())
                .unwrap();
            let jpeg = &written.iter().find(|(i, _)| *i == idx).unwrap().1;
            let want_jpeg = std::fs::read(out.join(format!("{}_thumb_{n}.jpg", item.id))).unwrap();
            thumbs += 1;
            thumb_bytes_equal += usize::from(*jpeg == want_jpeg);
            let (a, b) = (
                decode_jpeg_color(jpeg).unwrap(),
                decode_jpeg_color(&want_jpeg).unwrap(),
            );
            if a.dimensions() != b.dimensions() {
                failures.push(format!(
                    "{tag}: thumbnail {:?} vs {:?}",
                    a.dimensions(),
                    b.dimensions()
                ));
                continue;
            }
            let (mean, max) = diff(&a, &b);
            thumb_worst_mean = thumb_worst_mean.max(mean);
            thumb_worst_max = thumb_worst_max.max(max);
            if mean > 0.5 || max > 8 {
                failures.push(format!("{tag}: thumbnail mean {mean:.3} max {max}"));
            }
        }

        let (got, _) = run_split(&fx, item, tmp.path(), |save| {
            video::split_video(&fx.ffmpeg, &item.path, duration, &settings, save).unwrap()
        });
        let got: Vec<[f64; 2]> = got.iter().map(|s| [s.start_time, s.end_time]).collect();
        let want_v: Vec<[f64; 2]> = want["split_video"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| [r["start"].as_f64().unwrap(), r["end"].as_f64().unwrap()])
            .collect();
        if !same_pairs(&got, &want_v) {
            failures.push(format!("{}: split_video {got:?} vs {want_v:?}", item.id));
        }
    }
    println!(
        "frames: {exact}/{frames} exact, worst mean {worst_mean:.4} max {worst_max}; \
         thumbnails: {thumb_bytes_equal}/{thumbs} byte-identical, worst mean {thumb_worst_mean:.4} max {thumb_worst_max}"
    );
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
#[ignore = "decodes the fixture videos; run with --ignored"]
fn video_phash_matches_python() {
    let Some(fx) = fixture() else { return };
    let mut failures = Vec::new();
    let (mut samples, mut samples_exact) = (0, 0);
    for item in &fx.videos {
        let duration = media_duration(&item.path);
        let want = &fx.video["videos"][&item.id]["phash_samples"];
        let info = container_info(ffprobe_json(&item.path, FFPROBE_TIMEOUT).as_ref());
        let ts =
            phash::video_sample_timestamps(duration.unwrap_or(0.0), info.fps, info.frame_count);
        let want_ts: Vec<f64> = want["timestamps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_f64().unwrap())
            .collect();
        assert_eq!(ts, want_ts, "{}", item.id);
        let hashes = video::video_sample_hashes(&fx.ffmpeg, &item.path, info, &ts);
        for (i, (got, want)) in hashes
            .iter()
            .zip(want["hashes"].as_array().unwrap())
            .enumerate()
        {
            samples += 1;
            let want = want.as_str().map(|h| u64::from_str_radix(h, 16).unwrap());
            match (got, want) {
                (Some(g), Some(w)) => {
                    let d = phash::hamming(*g, w);
                    samples_exact += usize::from(d == 0);
                    if d > 2 {
                        failures.push(format!(
                            "{} sample {i} ({}s): {g:016x} vs {w:016x} ({d} bits)",
                            item.id, ts[i]
                        ));
                    }
                }
                (g, w) => failures.push(format!("{} sample {i}: {g:?} vs {w:?}", item.id)),
            }
        }
        let got = video::video_perceptual_hash(&fx.ffmpeg, &item.path, duration).unwrap();
        let want = fx.phash[&item.id].as_str().unwrap();
        let d = phash::hamming(
            u64::from_str_radix(&got, 16).unwrap(),
            u64::from_str_radix(want, 16).unwrap(),
        );
        println!("{}: {got} vs {want} ({d} bits)", item.id);
        if d > 2 {
            failures.push(format!(
                "{}: video hash {got} vs {want} ({d} bits)",
                item.id
            ));
        }
    }
    println!("samples: {samples_exact}/{samples} exact");
    assert!(failures.is_empty(), "{failures:#?}");
}
