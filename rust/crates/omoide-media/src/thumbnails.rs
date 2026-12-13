//! `app/thumbnails.py`: the thumbnail folder layout and media thumbnails.
//!
//! - Layout (C8): `<thumb_dir>/<kind>/<n>/<file>`, where `<n>` is a numbered
//!   folder that rolls over after `thumb_dir_folder_size` files
//!   ([`get_thumb_folder`]). Stored paths are relative to `thumb_dir` with
//!   forward slashes ([`to_posix_str`]).
//! - Photos: Pillow's `thumbnail((360, -1))` (360 px wide; BICUBIC with
//!   `reducing_gap=2.0`, i.e. `reduce()` first for large images), then
//!   `convert("RGB")` and a default `save(format="JPEG")` (quality 75,
//!   4:2:0). Byte-identical to Python ([`prepare_photo_thumbnail`],
//!   [`encode_thumbnail_jpeg`]).
//! - Videos: one ffmpeg frame at 1 s (else 0 s), 360 px wide
//!   ([`generate_thumbnail`]).
//! - Fixed (F90): narrower images and videos are not scaled up to 360 px.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use image::{DynamicImage, RgbImage, RgbaImage};
use omoide_ml::pillow::{Resample, reduce_u8, resize_u8_box, resize_u16_box};
use turbojpeg::{Compressor, Image as TjImage, PixelFormat, Subsamp};

use crate::decode::{
    Container, DecodeError, OpenedImage, cmyk_internal_to_rgb, decode_jpeg_cmyk, exif_transpose,
    open_image,
};
use crate::process::{RunError, run_silent};

/// `thumbnail((360, -1))`: the thumbnail width.
pub const THUMB_WIDTH: u32 = 360;
/// `generate_thumbnail`'s ffmpeg scale filter (Python: `scale=360:-1`,
/// which also scaled narrower videos up; F90).
pub const VIDEO_THUMB_SCALE: &str = "scale='min(360,iw)':-1";
/// `generate_thumbnail`'s ffmpeg timeout.
pub const VIDEO_THUMB_TIMEOUT: Duration = Duration::from_secs(20);

/// `to_posix_str`: forward slashes. A path with backslashes and no forward
/// slash is read as a Windows path.
pub fn to_posix_str(s: &str) -> String {
    if s.contains('\\') && !s.contains('/') {
        s.replace('\\', "/")
    } else {
        s.to_owned()
    }
}

/// `to_posix_str(path.relative_to(thumb_dir))`.
pub fn relative_thumb_path(thumb_dir: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(thumb_dir).unwrap_or(path);
    let parts: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    parts.join("/")
}

/// `(current folder, files in it)` per base directory, like Python's
/// `_thumb_folder_cache`, so a scan doesn't list the folder for every file.
fn folder_cache() -> &'static Mutex<HashMap<PathBuf, (PathBuf, u64)>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, (PathBuf, u64)>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// `os.path.normcase(os.path.abspath(path))`.
fn cache_key(path: &Path) -> PathBuf {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    if cfg!(windows) {
        PathBuf::from(abs.to_string_lossy().replace('/', "\\").to_lowercase())
    } else {
        abs
    }
}

/// `int(name)` for a folder name (Python accepts surrounding whitespace,
/// a sign and `_` separators).
fn folder_number(name: &str) -> Option<i64> {
    let t = name.trim();
    if t.starts_with('_') || t.ends_with('_') || t.contains("__") {
        return None;
    }
    t.replace('_', "").parse().ok()
}

/// `_load_thumb_folder_state`: the highest-numbered folder and its file
/// count; creates `1` when there is none. Fixed (F89): folders whose name is
/// not a number are ignored, where Python's `int(name)` raised and failed
/// every thumbnail of that kind.
fn load_folder_state(base: &Path) -> io::Result<(PathBuf, u64)> {
    std::fs::create_dir_all(base)?;
    let mut latest: Option<(i64, PathBuf)> = None;
    for entry in std::fs::read_dir(base)? {
        let entry = entry?;
        if !entry.path().is_dir() {
            continue;
        }
        let Some(n) = folder_number(&entry.file_name().to_string_lossy()) else {
            tracing::debug!(
                "Ignoring non-numeric thumbnail folder {}",
                entry.path().display()
            );
            continue;
        };
        // Python sorts by number and takes the last (stable: the last listed
        // of equal numbers).
        if latest.as_ref().is_none_or(|(m, _)| n >= *m) {
            latest = Some((n, entry.path()));
        }
    }
    let Some((_, folder)) = latest else {
        let folder = base.join("1");
        match std::fs::create_dir(&folder) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        return Ok((folder, 0));
    };
    let mut files = 0;
    for entry in std::fs::read_dir(&folder)? {
        if entry?.path().is_file() {
            files += 1;
        }
    }
    Ok((folder, files))
}

/// `get_thumb_folder(base)`: the folder the next thumbnail of `base` goes
/// to. Counts the file it hands out; starts folder `n + 1` once `n` holds
/// `folder_size` files.
pub fn get_thumb_folder(base: &Path, folder_size: u64) -> io::Result<PathBuf> {
    let key = cache_key(base);
    let mut cache = folder_cache().lock().unwrap_or_else(|e| e.into_inner());
    let state = match cache.get(&key) {
        Some(state) if state.0.is_dir() => state.clone(),
        _ => load_folder_state(base)?,
    };
    let (mut folder, mut count) = state;
    if count >= folder_size {
        let n = folder
            .file_name()
            .and_then(|n| folder_number(&n.to_string_lossy()))
            .unwrap_or(0);
        folder = base.join((n + 1).to_string());
        match std::fs::create_dir(&folder) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        count = 0;
    }
    cache.insert(key, (folder.clone(), count + 1));
    Ok(folder)
}

/// Pillow's `thumbnail((360, -1))` size: 360 wide, the height whose aspect
/// is closest to the source's (floor on ties, at least 1); `None` (keep the
/// image as it is) when it is at most 360 px wide. Fixed (F90): the `-1`
/// made Pillow's "already small enough" test always fail, so Python scaled
/// small images *up* to 360 px (a 3×1000 image to 360×120000).
pub fn thumbnail_size(width: u32, height: u32) -> Option<(u32, u32)> {
    thumbnail_size_for(THUMB_WIDTH, width, height)
}

/// [`thumbnail_size`] for `thumbnail((max_width, -1))`.
pub fn thumbnail_size_for(max_width: u32, width: u32, height: u32) -> Option<(u32, u32)> {
    if width <= max_width {
        return None;
    }
    let x = f64::from(max_width);
    let aspect = f64::from(width) / f64::from(height);
    let number = x / aspect;
    let key = |n: f64| {
        if n == 0.0 {
            0.0
        } else {
            (aspect - x / n).abs()
        }
    };
    let (lo, hi) = (number.floor(), number.ceil());
    let y = if key(hi) < key(lo) { hi } else { lo };
    Some((max_width, y.max(1.0) as u32))
}

/// A decoded image in the Pillow mode `Image.open` gives it (palette images
/// arrive expanded; only the resize filter depends on it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// `1` (1-bit PNG): NEAREST.
    One,
    L,
    La,
    Rgb,
    Rgba,
    Cmyk,
    /// `P`, expanded to RGB (3 channels) or RGBA (4): NEAREST.
    P,
    /// `I;16`.
    I16,
}

struct PilImage {
    mode: Mode,
    width: usize,
    height: usize,
    channels: usize,
    data: Vec<u8>,
    data16: Vec<u16>,
}

impl PilImage {
    fn new8(mode: Mode, width: u32, height: u32, channels: usize, data: Vec<u8>) -> Self {
        Self {
            mode,
            width: width as usize,
            height: height as usize,
            channels,
            data,
            data16: Vec::new(),
        }
    }

    /// From a decoded image; `palette`/`one_bit` come from the PNG header.
    fn from_dynamic(img: DynamicImage, palette: bool, one_bit: bool) -> Self {
        let (w, h) = (img.width(), img.height());
        match img {
            DynamicImage::ImageLuma8(i) => Self::new8(
                if one_bit { Mode::One } else { Mode::L },
                w,
                h,
                1,
                i.into_raw(),
            ),
            DynamicImage::ImageLumaA8(i) => Self::new8(Mode::La, w, h, 2, i.into_raw()),
            DynamicImage::ImageLumaA16(i) => Self::new8(
                Mode::La,
                w,
                h,
                2,
                i.into_raw().iter().map(|v| (v >> 8) as u8).collect(),
            ),
            DynamicImage::ImageRgb8(i) => Self::new8(
                if palette { Mode::P } else { Mode::Rgb },
                w,
                h,
                3,
                i.into_raw(),
            ),
            DynamicImage::ImageRgba8(i) => Self::new8(
                if palette { Mode::P } else { Mode::Rgba },
                w,
                h,
                4,
                i.into_raw(),
            ),
            DynamicImage::ImageRgb16(i) => Self::new8(
                Mode::Rgb,
                w,
                h,
                3,
                i.into_raw().iter().map(|v| (v >> 8) as u8).collect(),
            ),
            DynamicImage::ImageRgba16(i) => Self::new8(
                Mode::Rgba,
                w,
                h,
                4,
                i.into_raw().iter().map(|v| (v >> 8) as u8).collect(),
            ),
            DynamicImage::ImageLuma16(i) => Self {
                mode: Mode::I16,
                width: w as usize,
                height: h as usize,
                channels: 1,
                data: Vec::new(),
                data16: i.into_raw(),
            },
            other => Self::new8(Mode::Rgb, w, h, 3, other.to_rgb8().into_raw()),
        }
    }

    /// `Image.resize(size, BICUBIC, reducing_gap=2.0)`.
    fn resize(self, out_w: usize, out_h: usize) -> Self {
        let full = [0.0, 0.0, self.width as f64, self.height as f64];
        let (w, h, ch) = (self.width, self.height, self.channels);
        let data = match self.mode {
            Mode::One | Mode::P => {
                resize_u8_box(&self.data, w, h, ch, full, out_w, out_h, Resample::Nearest)
            }
            Mode::I16 => {
                // Fixed (F91): Pillow can't `reduce()` an `I;16` image and
                // raised, so large 16-bit grayscale images got no thumbnail;
                // Rust resamples them without the reduce step.
                let data16 =
                    resize_u16_box(&self.data16, w, h, full, out_w, out_h, Resample::Bicubic);
                return Self {
                    width: out_w,
                    height: out_h,
                    data16,
                    ..self
                };
            }
            Mode::La | Mode::Rgba => {
                // convert("La"/"RGBa") → resize → convert back
                let pre = premultiply(&self.data, ch);
                unpremultiply(
                    &reducing_resize(&pre, w, h, ch, out_w, out_h, Resample::Bicubic),
                    ch,
                )
            }
            Mode::L | Mode::Rgb | Mode::Cmyk => {
                reducing_resize(&self.data, w, h, ch, out_w, out_h, Resample::Bicubic)
            }
        };
        Self {
            width: out_w,
            height: out_h,
            data,
            ..self
        }
    }

    /// `convert("RGB")`.
    fn into_rgb(self) -> RgbImage {
        let (w, h) = (self.width as u32, self.height as u32);
        let px: Vec<u8> = match self.mode {
            Mode::One | Mode::L => self.data.iter().flat_map(|&v| [v; 3]).collect(),
            Mode::La => self
                .data
                .as_chunks::<2>()
                .0
                .iter()
                .flat_map(|p| [p[0]; 3])
                .collect(),
            Mode::Rgb => self.data,
            Mode::Rgba | Mode::P if self.channels == 4 => self
                .data
                .as_chunks::<4>()
                .0
                .iter()
                .flat_map(|p| [p[0], p[1], p[2]])
                .collect(),
            Mode::Rgba | Mode::P => self.data,
            Mode::Cmyk => return cmyk_internal_to_rgb(w, h, &self.data),
            Mode::I16 => self
                .data16
                .iter()
                .flat_map(|&v| [v.min(255) as u8; 3])
                .collect(),
        };
        RgbImage::from_raw(w, h, px).expect("size")
    }
}

/// `MULDIV255`: `(a·b + 128 + ((a·b + 128) >> 8)) >> 8`.
fn muldiv255(a: u32, b: u32) -> u8 {
    let t = a * b + 128;
    (((t >> 8) + t) >> 8) as u8
}

/// `rgbA2rgba`/`lA2la`: colour channels multiplied by alpha (last channel).
fn premultiply(data: &[u8], ch: usize) -> Vec<u8> {
    let mut out = data.to_vec();
    for px in out.chunks_exact_mut(ch) {
        let a = u32::from(px[ch - 1]);
        for v in &mut px[..ch - 1] {
            *v = muldiv255(u32::from(*v), a);
        }
    }
    out
}

/// `rgba2rgbA`/`la2lA`: colour channels divided by alpha (truncating),
/// unchanged where alpha is 0 or 255.
fn unpremultiply(data: &[u8], ch: usize) -> Vec<u8> {
    let mut out = data.to_vec();
    for px in out.chunks_exact_mut(ch) {
        let a = u32::from(px[ch - 1]);
        if a == 0 || a == 255 {
            continue;
        }
        for v in &mut px[..ch - 1] {
            *v = (255 * u32::from(*v) / a).min(255) as u8;
        }
    }
    out
}

/// The 8-bit part of `Image.resize(size, filter, box=None,
/// reducing_gap=2.0)`: `reduce()` by `int(src / out / 2)` per axis over the
/// `_get_safe_box`, then resample the remaining fractional box.
fn reducing_resize(
    src: &[u8],
    width: usize,
    height: usize,
    ch: usize,
    out_w: usize,
    out_h: usize,
    filter: Resample,
) -> Vec<u8> {
    const REDUCING_GAP: f64 = 2.0;
    let bx = [0.0, 0.0, width as f64, height as f64];
    let factor = |extent: f64, size: usize| ((extent / size as f64 / REDUCING_GAP) as usize).max(1);
    let (fx, fy) = (factor(bx[2] - bx[0], out_w), factor(bx[3] - bx[1], out_h));
    if fx == 1 && fy == 1 {
        return resize_u8_box(src, width, height, ch, bx, out_w, out_h, filter);
    }
    // _get_safe_box: the filter's support − 0.5, scaled per axis
    let support = match filter {
        Resample::Nearest => 0.0,
        Resample::Bilinear => 0.5,
        Resample::Bicubic => 1.5,
        Resample::Lanczos => 2.5,
    };
    let support_x = support * ((bx[2] - bx[0]) / out_w as f64);
    let support_y = support * ((bx[3] - bx[1]) / out_h as f64);
    let rb = [
        ((bx[0] - support_x) as i64).max(0) as usize,
        ((bx[1] - support_y) as i64).max(0) as usize,
        ((bx[2] + support_x).ceil() as usize).min(width),
        ((bx[3] + support_y).ceil() as usize).min(height),
    ];
    let (reduced, rw, rh) = reduce_u8(src, width, ch, (fx, fy), rb);
    let nb = [
        (bx[0] - rb[0] as f64) / fx as f64,
        (bx[1] - rb[1] as f64) / fy as f64,
        (bx[2] - rb[0] as f64) / fx as f64,
        (bx[3] - rb[1] as f64) / fy as f64,
    ];
    resize_u8_box(&reduced, rw, rh, ch, nb, out_w, out_h, filter)
}

/// Face thumbnail width (`thumbnail((320, -1))`).
pub const FACE_THUMB_WIDTH: u32 = 320;

/// A face crop's thumbnail file: `Image.fromarray(crop).thumbnail((320,
/// -1), LANCZOS)` saved as JPEG with `quality=85, optimize=True,
/// progressive=True`. Crops at most 320 px wide keep their size (Python
/// scaled them up to 320 px, the F90 bug, fixed here too: F111).
pub fn face_thumbnail_jpeg(crop: &RgbImage) -> Result<Vec<u8>, String> {
    let (w, h) = crop.dimensions();
    let resized;
    let img = match thumbnail_size_for(FACE_THUMB_WIDTH, w, h) {
        Some((tw, th)) => {
            let data = reducing_resize(
                crop.as_raw(),
                w as usize,
                h as usize,
                3,
                tw as usize,
                th as usize,
                Resample::Lanczos,
            );
            resized = RgbImage::from_raw(tw, th, data).ok_or("resize output size")?;
            &resized
        }
        None => crop,
    };
    let mut c = Compressor::new().map_err(|e| e.to_string())?;
    c.set_quality(85).map_err(|e| e.to_string())?;
    c.set_subsamp(Subsamp::Sub2x2).map_err(|e| e.to_string())?;
    c.set_optimize(true).map_err(|e| e.to_string())?;
    c.set_progressive(true).map_err(|e| e.to_string())?;
    c.compress_to_vec(TjImage {
        pixels: img.as_raw().as_slice(),
        width: img.width() as usize,
        pitch: img.width() as usize * 3,
        height: img.height() as usize,
        format: PixelFormat::RGB,
    })
    .map_err(|e| e.to_string())
}

/// PNG header facts Pillow's mode depends on: `(palette, 1-bit gray)`.
fn png_mode_flags(data: &[u8]) -> (bool, bool) {
    if data.len() < 26 || &data[..8] != b"\x89PNG\r\n\x1a\n" || &data[12..16] != b"IHDR" {
        return (false, false);
    }
    let (depth, color) = (data[24], data[25]);
    (color == 3, color == 0 && depth == 1)
}

/// The last JPEG `COM` segment (`im.info["comment"]`), which Pillow writes
/// into the saved thumbnail.
fn jpeg_comment(data: &[u8]) -> Option<Vec<u8>> {
    if !data.starts_with(&[0xFF, 0xD8]) {
        return None;
    }
    let mut comment = None;
    let mut i = 2;
    while i + 4 <= data.len() && data[i] == 0xFF {
        let marker = data[i + 1];
        if marker == 0xFF {
            i += 1;
            continue;
        }
        if marker == 0xDA || marker == 0xD9 {
            break;
        }
        if (0xD0..=0xD7).contains(&marker) || marker == 0x01 {
            i += 2;
            continue;
        }
        let len = usize::from(u16::from_be_bytes([data[i + 2], data[i + 3]]));
        if len < 2 || i + 2 + len > data.len() {
            break;
        }
        if marker == 0xFE {
            comment = Some(data[i + 4..i + 2 + len].to_vec());
        }
        i += 2 + len;
    }
    comment
}

/// A photo thumbnail ready to save: Pillow's prepared thumbnail after
/// `convert("RGB")`, plus the source JPEG comment Pillow carries over.
#[derive(Debug, Clone)]
pub struct PreparedThumbnail {
    pub image: RgbImage,
    pub comment: Option<Vec<u8>>,
}

/// `_apply_thumbnail_orientation(img)` + `img.thumbnail((360, -1))` +
/// `convert("RGB")` for an opened photo. JPEGs can decode at a reduced
/// scale when only the thumbnail is needed.
pub fn prepare_photo_thumbnail(
    opened: &OpenedImage,
    auto_rotate: bool,
) -> Result<PreparedThumbnail, DecodeError> {
    prepare_photo_thumbnail_from(opened, None, auto_rotate)
}

/// [`prepare_photo_thumbnail`] reusing `decoded` (`opened.decode()`, e.g.
/// already decoded for the pHash) instead of decoding again; CMYK JPEGs
/// are still read in CMYK.
pub fn prepare_photo_thumbnail_from(
    opened: &OpenedImage,
    decoded: Option<DynamicImage>,
    auto_rotate: bool,
) -> Result<PreparedThumbnail, DecodeError> {
    let data = opened.data();
    let cmyk = if opened.container() == Container::Jpeg {
        decode_jpeg_cmyk(data)
    } else {
        None
    };
    let orientation = if auto_rotate { opened.orientation() } else { 1 };
    let (w, h) = opened.size();
    let swaps_axes = matches!(orientation, 5..=8);
    let target = if swaps_axes {
        thumbnail_size(h, w)
    } else {
        thumbnail_size(w, h)
    };
    let (img, cmyk) = match cmyk {
        // Carried as RGBA bytes so the EXIF transpose can move it.
        Some((w, h, px)) => (
            DynamicImage::ImageRgba8(RgbaImage::from_raw(w, h, px).expect("size")),
            true,
        ),
        None => match decoded {
            Some(img) => (img, false),
            None => {
                let img = if let Some((tw, th)) = target {
                    let (tw, th) = if swaps_axes { (th, tw) } else { (tw, th) };
                    opened.decode_preview((tw.saturating_mul(2), th.saturating_mul(2)))?
                } else {
                    opened.decode()?
                };
                (img, false)
            }
        },
    };
    let img = exif_transpose(img, orientation);
    let pil = if cmyk {
        let (w, h) = (img.width(), img.height());
        PilImage::new8(Mode::Cmyk, w, h, 4, img.into_rgba8().into_raw())
    } else {
        let (palette, one_bit) = match opened.container() {
            Container::Other(image::ImageFormat::Png) => png_mode_flags(data),
            _ => (false, false),
        };
        PilImage::from_dynamic(img, palette, one_bit)
    };
    let pil = match target {
        Some((tw, th)) if (pil.width, pil.height) != (tw as usize, th as usize) => {
            pil.resize(tw as usize, th as usize)
        }
        _ => pil,
    };
    let comment = if opened.container() == Container::Jpeg {
        jpeg_comment(data)
    } else {
        None
    };
    Ok(PreparedThumbnail {
        image: pil.into_rgb(),
        comment,
    })
}

/// `img.save(path, format="JPEG")` with Pillow's defaults: libjpeg quality
/// 75, 4:2:0, JFIF header, the source comment as a `COM` segment after it.
pub fn encode_thumbnail_jpeg(thumb: &PreparedThumbnail) -> Result<Vec<u8>, String> {
    let img = &thumb.image;
    let mut c = Compressor::new().map_err(|e| e.to_string())?;
    c.set_quality(75).map_err(|e| e.to_string())?;
    c.set_subsamp(Subsamp::Sub2x2).map_err(|e| e.to_string())?;
    let mut jpeg = c
        .compress_to_vec(TjImage {
            pixels: img.as_raw().as_slice(),
            width: img.width() as usize,
            pitch: img.width() as usize * 3,
            height: img.height() as usize,
            format: PixelFormat::RGB,
        })
        .map_err(|e| e.to_string())?;
    if let Some(comment) = thumb.comment.as_deref().filter(|c| c.len() <= 65533) {
        // SOI, then APP0 (JFIF) when present
        let mut at = 2;
        if jpeg.get(2..4) == Some(&[0xFF, 0xE0]) {
            at = 4 + usize::from(u16::from_be_bytes([jpeg[4], jpeg[5]]));
        }
        let mut seg = vec![0xFF, 0xFE];
        seg.extend_from_slice(&((comment.len() + 2) as u16).to_be_bytes());
        seg.extend_from_slice(comment);
        jpeg.splice(at..at, seg);
    }
    Ok(jpeg)
}

/// `save_thumbnail_image(media, img)`: writes `<media_id>.jpg` into the
/// current `<thumb_dir>/media` folder and returns its relative path, or
/// Python's error text.
pub fn save_thumbnail_image(
    thumb_dir: &Path,
    folder_size: u64,
    media_id: i64,
    thumb: &PreparedThumbnail,
) -> Result<String, String> {
    let folder = get_thumb_folder(&thumb_dir.join("media"), folder_size)
        .map_err(|e| format!("Unable to save thumbnail: {e}"))?;
    let path = folder.join(format!("{media_id}.jpg"));
    let written = encode_thumbnail_jpeg(thumb)
        .and_then(|jpeg| std::fs::write(&path, jpeg).map_err(|e| e.to_string()));
    if let Err(e) = written {
        tracing::warn!("Failed to save thumbnail for media {media_id}: {e}");
        return Err(format!("Unable to save thumbnail: {e}"));
    }
    Ok(relative_thumb_path(thumb_dir, &path))
}

/// The scene-thumbnail store behind [`crate::video::SaveThumb`]:
/// `<thumb_dir>/scenes/<n>/<media_id>_frame_<idx>.jpg`, returning the path
/// relative to `thumb_dir` (`_extract_frame_worker`/`_split_by_frames`).
/// Like `cv2.imwrite`, a failed write is only logged; the path is still
/// returned.
pub fn save_scene_thumbnail(
    thumb_dir: &Path,
    folder_size: u64,
    media_id: i64,
    idx: usize,
    jpeg: &[u8],
) -> String {
    let base = thumb_dir.join("scenes");
    let folder = get_thumb_folder(&base, folder_size).unwrap_or_else(|e| {
        tracing::warn!("Thumbnail folder {}: {e}", base.display());
        base.clone()
    });
    let path = folder.join(format!("{media_id}_frame_{idx}.jpg"));
    if let Err(e) = std::fs::write(&path, jpeg) {
        tracing::warn!("Failed to write scene thumbnail {}: {e}", path.display());
    }
    relative_thumb_path(thumb_dir, &path)
}

/// Python's `repr()` of a list of strings, for `CalledProcessError` text.
fn py_list_repr(items: &[String]) -> String {
    let quoted: Vec<String> = items
        .iter()
        .map(|s| {
            let body = s.replace('\\', "\\\\");
            if s.contains('\'') && !s.contains('"') {
                format!("\"{body}\"")
            } else {
                format!("'{}'", body.replace('\'', "\\'"))
            }
        })
        .collect();
    format!("[{}]", quoted.join(", "))
}

/// `generate_thumbnail(media)`: the media thumbnail from the file itself.
/// Videos: ffmpeg grabs one frame at 1 s, else at 0 s (20 s timeout each),
/// scaled to 360 px wide (narrower videos keep their size, F90). Photos: decoded again and thumbnailed like
/// [`prepare_photo_thumbnail`]. Returns the relative path or Python's error
/// text (stored as `media.processing_error`).
pub fn generate_thumbnail(
    ffmpeg: &Path,
    thumb_dir: &Path,
    folder_size: u64,
    media_id: i64,
    path: &Path,
    is_video: bool,
    auto_rotate: bool,
) -> Result<String, String> {
    let folder = get_thumb_folder(&thumb_dir.join("media"), folder_size)
        .map_err(|e| format!("Unexpected error generating thumbnail: {e}"))?;
    let thumb_path = folder.join(format!("{media_id}.jpg"));
    if is_video {
        let staging =
            tempfile::tempdir_in(&folder).map_err(|e| format!("Unable to stage thumbnail: {e}"))?;
        let mut last_error = None;
        let mut produced = false;
        for seek in ["1", "0"] {
            let output = staging.path().join(format!("frame-{seek}.jpg"));
            let args: Vec<String> = [
                "-hide_banner",
                "-loglevel",
                "error",
                "-ss",
                seek,
                "-i",
                &path.to_string_lossy(),
                "-vf",
                VIDEO_THUMB_SCALE,
                "-vframes",
                "1",
                "-y",
                &output.to_string_lossy(),
            ]
            .map(str::to_owned)
            .into();
            match run_silent(ffmpeg, &args, VIDEO_THUMB_TIMEOUT) {
                Err(RunError::Timeout(_)) => {
                    tracing::error!(
                        "ffmpeg timed out generating thumbnail for {} (20s)",
                        path.display()
                    );
                    return Err("ffmpeg timed out while generating thumbnail".into());
                }
                Err(RunError::Spawn(e)) => {
                    tracing::error!(
                        "Unexpected ffmpeg error while thumbnailing {}: {e}",
                        path.display()
                    );
                    return Err(format!("Unexpected ffmpeg error: {e}"));
                }
                Ok(out) if !out.success() => {
                    let mut argv = vec!["ffmpeg".to_owned()];
                    argv.extend(args[..args.len() - 1].iter().cloned());
                    argv.push(thumb_path.to_string_lossy().into_owned());
                    last_error = Some(format!(
                        "ffmpeg failed to generate thumbnail: Command '{}' returned non-zero exit status {}.",
                        py_list_repr(&argv),
                        out.code()
                    ));
                    tracing::debug!(
                        "ffmpeg failed with -ss {seek} for {}, {}",
                        path.display(),
                        if seek == "1" {
                            "retrying with -ss 0"
                        } else {
                            "giving up"
                        }
                    );
                    continue;
                }
                Ok(_) => {}
            }
            if output
                .metadata()
                .is_ok_and(|meta| meta.is_file() && meta.len() > 0)
            {
                std::fs::rename(&output, &thumb_path)
                    .map_err(|e| format!("Unable to replace thumbnail: {e}"))?;
                produced = true;
                break;
            }
        }
        if !produced {
            tracing::error!("ffmpeg failed to generate thumbnail for {}", path.display());
            return Err(
                last_error.unwrap_or_else(|| "ffmpeg did not produce a thumbnail file".into())
            );
        }
    } else {
        let thumb = match open_image(path).and_then(|o| prepare_photo_thumbnail(&o, auto_rotate)) {
            Ok(t) => t,
            Err(DecodeError::Unidentified(_)) => {
                tracing::warn!("Couldn't open {}", path.display());
                return Err("File is not a valid image".into());
            }
            Err(e) => {
                tracing::warn!(
                    "Failed to process image {}, because of: {e}",
                    path.display()
                );
                return Err(format!("Unable to read image: {}", e.py_str()));
            }
        };
        let written = encode_thumbnail_jpeg(&thumb)
            .and_then(|jpeg| std::fs::write(&thumb_path, jpeg).map_err(|e| e.to_string()));
        if let Err(e) = written {
            tracing::warn!("Failed to save thumbnail for {}: {e}", path.display());
            return Err(format!("Unable to save thumbnail: {e}"));
        }
        if !thumb_path.is_file() {
            return Err("Thumbnail file was not created".into());
        }
    }
    Ok(relative_thumb_path(thumb_dir, &thumb_path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn posix_paths() {
        assert_eq!(to_posix_str("media\\1\\5.jpg"), "media/1/5.jpg");
        assert_eq!(to_posix_str("media/1\\5.jpg"), "media/1\\5.jpg");
        let base = Path::new("/t");
        assert_eq!(
            relative_thumb_path(base, &base.join("media").join("1").join("5.jpg")),
            "media/1/5.jpg"
        );
    }

    #[test]
    fn thumbnail_size_like_pillow() {
        // Pillow 13 `thumbnail((360, -1))` on these sizes
        assert_eq!(thumbnail_size(1067, 1600), Some((360, 540)));
        assert_eq!(thumbnail_size(1920, 1080), Some((360, 203)));
        assert_eq!(thumbnail_size(4032, 3024), Some((360, 270)));
        assert_eq!(thumbnail_size(10_000, 1), Some((360, 1)));
        assert_eq!(thumbnail_size(361, 1000), Some((360, 997)));
        // F90 fixed: Pillow gives (360, 270) and (360, 120000)
        assert_eq!(thumbnail_size(40, 30), None);
        assert_eq!(thumbnail_size(3, 1000), None);
    }

    #[test]
    fn short_clip_replaces_old_thumbnail_and_failed_retry_keeps_it() {
        let Some(ffmpeg) = crate::ffmpeg::which("ffmpeg") else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("short.mp4");
        let status = std::process::Command::new(&ffmpeg)
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=blue:s=64x48:d=0.12",
                "-c:v",
                "mpeg4",
            ])
            .arg(&video)
            .status()
            .unwrap();
        assert!(status.success());
        let thumbs = dir.path().join("thumbs");
        let old = thumbs.join("media/1/42.jpg");
        std::fs::create_dir_all(old.parent().unwrap()).unwrap();
        std::fs::write(&old, b"previous thumbnail").unwrap();
        assert!(
            generate_thumbnail(
                &ffmpeg,
                &thumbs,
                100,
                42,
                &dir.path().join("missing.mp4"),
                true,
                false
            )
            .is_err()
        );
        assert_eq!(std::fs::read(&old).unwrap(), b"previous thumbnail");
        let result = generate_thumbnail(&ffmpeg, &thumbs, 100, 42, &video, true, false).unwrap();
        assert_eq!(result, "media/1/42.jpg");
        let thumbnail = image::open(old).unwrap().into_rgb8();
        assert_eq!(thumbnail.dimensions(), (64, 48));
        assert!(thumbnail.get_pixel(0, 0)[2] > 200);
    }

    #[test]
    fn folder_rotation() {
        let tmp = tempfile::tempdir().unwrap();
        let names = |base: &Path, n: usize| -> Vec<String> {
            (0..n)
                .map(|_| {
                    get_thumb_folder(base, 3)
                        .unwrap()
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .into_owned()
                })
                .collect()
        };
        // dump_thumbnail_fixtures.py `rotation`
        assert_eq!(
            names(&tmp.path().join("fresh"), 8),
            ["1", "1", "1", "2", "2", "2", "3", "3"]
        );
        let existing = tmp.path().join("existing");
        for (name, files) in [("2", 3), ("10", 2)] {
            std::fs::create_dir_all(existing.join(name)).unwrap();
            for i in 0..files {
                std::fs::write(existing.join(name).join(format!("{i}.jpg")), b"x").unwrap();
            }
        }
        std::fs::create_dir(existing.join("10").join("sub")).unwrap();
        assert_eq!(names(&existing, 5), ["10", "11", "11", "11", "12"]);
        // F89 fixed: a non-numeric folder is ignored (Python: ValueError)
        let bad = tmp.path().join("non_numeric");
        std::fs::create_dir_all(bad.join("1")).unwrap();
        std::fs::create_dir(bad.join("tmp")).unwrap();
        assert_eq!(names(&bad, 1), ["1"]);
        assert_eq!(folder_number(" 12 "), Some(12));
        assert_eq!(folder_number("1_0"), Some(10));
        assert_eq!(folder_number("x"), None);
    }

    #[test]
    fn scene_thumbnails_rotate_under_scenes() {
        let tmp = tempfile::tempdir().unwrap();
        let rel: Vec<String> = (0..3)
            .map(|i| save_scene_thumbnail(tmp.path(), 2, 7, i, b"jpeg"))
            .collect();
        assert_eq!(
            rel,
            [
                "scenes/1/7_frame_0.jpg",
                "scenes/1/7_frame_1.jpg",
                "scenes/2/7_frame_2.jpg"
            ]
        );
        assert_eq!(
            std::fs::read(tmp.path().join("scenes/2/7_frame_2.jpg")).unwrap(),
            b"jpeg"
        );
    }

    #[test]
    fn premultiply_round_trip_rules() {
        assert_eq!(premultiply(&[200, 128], 2), [100, 128]);
        assert_eq!(unpremultiply(&[100, 128], 2), [199, 128]);
        assert_eq!(unpremultiply(&[100, 0], 2), [100, 0]);
    }

    #[test]
    fn comment_is_spliced_after_jfif() {
        let thumb = PreparedThumbnail {
            image: RgbImage::from_pixel(8, 8, image::Rgb([10, 20, 30])),
            comment: Some(b"hi".to_vec()),
        };
        let jpeg = encode_thumbnail_jpeg(&thumb).unwrap();
        assert_eq!(jpeg_comment(&jpeg), Some(b"hi".to_vec()));
        assert_eq!(&jpeg[2..4], &[0xFF, 0xE0]);
        assert!(decode_jpeg_cmyk(&jpeg).is_none());
    }
}
