//! F357: 10-bit video (iPhone HLG/Dolby Vision HEVC) is hashed and scanned
//! for scenes like 8-bit video. ffmpeg's PPM encoder writes 16-bit pixels for
//! 10-bit input unless asked for `rgb24`, and the 8-bit reader dropped them.

use std::path::Path;
use std::process::Command;

use omoide_media::ffmpeg::find_existing_ffmpeg;
use omoide_media::video::{detect_scenes_full_decode, video_perceptual_hash};

/// Encodes ffmpeg's `testsrc2` (120 s at 10 fps, a hard cut to black after
/// 60 s, past the detector's 500-frame minimum scene length) losslessly with
/// FFV1 in the given pixel format.
fn clip(ffmpeg: &Path, dir: &Path, pix_fmt: &str) -> std::path::PathBuf {
    let out = dir.join(format!("{pix_fmt}.mkv"));
    let status = Command::new(ffmpeg)
        .args(["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i"])
        .arg(
            "testsrc2=s=320x240:r=10:d=60[a];color=c=black:s=320x240:r=10:d=60[b];[a][b]concat=n=2",
        )
        .args(["-c:v", "ffv1", "-pix_fmt", pix_fmt, "-y"])
        .arg(&out)
        .status()
        .unwrap();
    assert!(status.success(), "ffmpeg could not encode {pix_fmt}");
    out
}

#[test]
fn ten_bit_video_is_hashed_and_split_like_eight_bit() {
    let Some(ffmpeg) = find_existing_ffmpeg(None) else {
        eprintln!("SKIP: no ffmpeg");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let eight = clip(&ffmpeg, dir.path(), "yuv420p");
    let ten = clip(&ffmpeg, dir.path(), "yuv420p10le");

    let hash8 = video_perceptual_hash(&ffmpeg, &eight, Some(120.0)).expect("8-bit hash");
    let hash10 = video_perceptual_hash(&ffmpeg, &ten, Some(120.0)).expect("10-bit hash");
    let distance = (u64::from_str_radix(&hash8, 16).unwrap()
        ^ u64::from_str_radix(&hash10, 16).unwrap())
    .count_ones();
    assert!(distance <= 2, "{hash8} vs {hash10}");

    let scenes8 = detect_scenes_full_decode(&ffmpeg, &eight, 10.0, 0).unwrap();
    let scenes10 = detect_scenes_full_decode(&ffmpeg, &ten, 10.0, 0).unwrap();
    assert_eq!(scenes10, scenes8);
    assert_eq!(scenes10.len(), 2, "{scenes10:?}");
}
