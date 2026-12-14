//! Opening and decoding images the way the Python app does with Pillow:
//! `app/raw.py::open_image` (RAW → embedded preview, HEIF through
//! pillow-heif, everything else `Image.open`), Pillow's `getexif()`
//! orientation, JPEG `draft()` (libjpeg DCT scaling), `ImageOps.exif_transpose`
//! and `convert("RGB")`.
//!
//! Decoded images are `DynamicImage`s with Pillow's mode semantics: `L`,
//! `LA`, `RGB`, `RGBA` 8-bit; `I;16` as `Luma16` (Pillow clips it at 255 when
//! converting); 16-bit RGB(A) PNGs as `Rgb16`/`Rgba16` (Pillow keeps the high
//! bytes). Palette images arrive expanded to RGB(A).

use std::path::{Path, PathBuf};

use image::{DynamicImage, GrayImage, ImageFormat, RgbImage};
use turbojpeg::{Colorspace, Decompressor, Image as TjImage, PixelFormat, ScalingFactor};

use crate::heif;

/// `app/raw.py::RAW_SUFFIXES`: decided by suffix, like Python.
pub const RAW_SUFFIXES: [&str; 12] = [
    ".arw", ".cr2", ".cr3", ".nef", ".nrw", ".raf", ".dng", ".rw2", ".orf", ".pef", ".srw", ".raw",
];

#[derive(Debug, thiserror::Error)]
pub enum DecodeError {
    #[error("I/O error on {}: {source}", path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    /// Pillow's `UnidentifiedImageError`.
    #[error("cannot identify image file {}", .0.display())]
    Unidentified(PathBuf),
    #[error("{}: {message}", path.display())]
    Decode { path: PathBuf, message: String },
}

impl DecodeError {
    /// `str(exc)` of the Python exception this stands for: the decoder's
    /// message without the path for decode errors.
    pub fn py_str(&self) -> String {
        match self {
            DecodeError::Decode { message, .. } => message.clone(),
            DecodeError::Unidentified(path) => {
                let p = path.to_string_lossy().replace('\\', "\\\\");
                format!("cannot identify image file '{p}'")
            }
            DecodeError::Io { .. } => self.to_string(),
        }
    }
}

/// How an opened file is decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Container {
    Jpeg,
    Heif,
    /// A RAW file's preview decoded by rawler (non-TIFF RAW formats; a
    /// TIFF-based RAW's embedded JPEG opens as `Jpeg`).
    RawPreview,
    /// Anything the `image` crate reads (PNG, GIF, BMP, TIFF, WebP, …).
    Other(ImageFormat),
}

/// `Image.open(path)`: the container, stored size and EXIF orientation,
/// before the pixels are decoded.
#[derive(Debug)]
pub struct OpenedImage {
    path: PathBuf,
    data: Vec<u8>,
    container: Container,
    width: u32,
    height: u32,
    orientation: u32,
    /// The RAW preview, decoded when the file is opened.
    preview: Option<DynamicImage>,
    /// Already "loaded" in Pillow's sense, so `draft()` has no effect: a RAW
    /// file's embedded JPEG (`app/raw.py` calls `image.load()`, §16 F102).
    loaded: bool,
}

pub fn is_raw_path(path: &Path) -> bool {
    path.extension()
        .map(|e| format!(".{}", e.to_string_lossy().to_lowercase()))
        .is_some_and(|ext| RAW_SUFFIXES.contains(&ext.as_str()))
}

/// `open_image(path)` (`app/raw.py`).
pub fn open_image(path: &Path) -> Result<OpenedImage, DecodeError> {
    let data = std::fs::read(path).map_err(|source| DecodeError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if is_raw_path(path) {
        return open_raw(path, data);
    }
    open_bytes(path, data)
}

/// `Image.open` on in-memory bytes (`path` only names the file in errors).
pub fn open_bytes(path: &Path, data: Vec<u8>) -> Result<OpenedImage, DecodeError> {
    let err = |message: String| DecodeError::Decode {
        path: path.to_path_buf(),
        message,
    };
    if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
        let header = turbojpeg::read_header(&data).map_err(|e| err(e.to_string()))?;
        let orientation = orientation(Container::Jpeg, &data);
        return Ok(OpenedImage {
            path: path.to_path_buf(),
            container: Container::Jpeg,
            width: header.width as u32,
            height: header.height as u32,
            orientation,
            data,
            preview: None,
            loaded: false,
        });
    }
    if heif::is_heif(&data) {
        // pillow-heif decodes on open; the transformed size is the image size.
        let img = heif::decode_heif(&data).map_err(err)?;
        return Ok(OpenedImage {
            path: path.to_path_buf(),
            container: Container::Heif,
            width: img.width(),
            height: img.height(),
            orientation: 1,
            data: Vec::new(),
            preview: Some(img),
            loaded: true,
        });
    }
    let format =
        image::guess_format(&data).map_err(|_| DecodeError::Unidentified(path.to_path_buf()))?;
    let (width, height) = image::ImageReader::with_format(std::io::Cursor::new(&data), format)
        .into_dimensions()
        .map_err(|e| err(e.to_string()))?;
    let container = Container::Other(format);
    let orientation = orientation(container, &data);
    Ok(OpenedImage {
        path: path.to_path_buf(),
        container,
        width,
        height,
        orientation,
        data,
        preview: None,
        loaded: false,
    })
}

/// rawpy's `extract_thumb()`. For TIFF-based RAW (ARW, CR2, DNG, NEF,
/// PEF, …) this is LibRaw's choice of embedded JPEG, opened as a JPEG like
/// Python does (so `draft` scaling and the decode are Pillow's). LibRaw
/// splices its own EXIF header into those bytes, carrying only the
/// orientation that matters here: the container's `Orientation` through
/// LibRaw's `flip` (identical for 1–8, 0 → 8). Other RAW (CR3, RAF, …) falls
/// back to rawler's decoded preview (orientation 1, no `draft`; §16 F81).
fn open_raw(path: &Path, data: Vec<u8>) -> Result<OpenedImage, DecodeError> {
    let err = |message: String| DecodeError::Decode {
        path: path.to_path_buf(),
        message,
    };
    if let Some(range) = embedded_jpeg(&data) {
        let orientation = raw_orientation(&data);
        let jpeg = data[range].to_vec();
        let mut opened = open_bytes(path, jpeg)?;
        opened.orientation = orientation;
        opened.loaded = true;
        return Ok(opened);
    }
    // CR3, RAF and RW2: LibRaw's preview is a complete JPEG with its own
    // EXIF, which Pillow opened with that EXIF's orientation (F359).
    if let Some(range) = container_preview_jpeg(&data) {
        let jpeg = data[range].to_vec();
        let mut opened = open_bytes(path, jpeg)?;
        opened.loaded = true;
        // CR3's JPEG track has no EXIF; LibRaw adds the camera's (CMT1).
        if opened.orientation == 1 {
            opened.orientation = crate::exif::read_image_exif(&data)
                .and_then(|e| e.orientation())
                .unwrap_or(1);
        }
        return Ok(opened);
    }
    let source = rawler::rawsource::RawSource::new_from_slice(&data);
    let decoder = rawler::get_decoder(&source).map_err(|e| err(e.to_string()))?;
    let params = rawler::decoders::RawDecodeParams::default();
    let preview = match decoder.preview_image(&source, &params) {
        Ok(Some(img)) => img,
        _ => decoder
            .thumbnail_image(&source, &params)
            .map_err(|e| err(e.to_string()))?
            .ok_or_else(|| err("no embedded preview".into()))?,
    };
    Ok(OpenedImage {
        path: path.to_path_buf(),
        container: Container::RawPreview,
        width: preview.width(),
        height: preview.height(),
        orientation: 1,
        data: Vec::new(),
        preview: Some(preview),
        loaded: true,
    })
}

/// The full JPEG preview LibRaw's `extract_thumb` returns for containers
/// that are not plain TIFF (F359): RAF's header pointer, RW2's `JpgFromRaw`
/// (IFD0 tag 0x2E) and CR3's largest JPEG track. `None` for other data or
/// when the bytes there are not a JPEG.
pub fn container_preview_jpeg(data: &[u8]) -> Option<std::ops::Range<usize>> {
    let jpeg = |start: usize, len: usize| {
        let end = start.checked_add(len)?;
        (len > 3 && data.get(start..start + 3)? == [0xFF, 0xD8, 0xFF] && end <= data.len())
            .then_some(start..end)
    };
    let be32 = |o: usize| Some(u32::from_be_bytes(data.get(o..o + 4)?.try_into().ok()?) as usize);
    if data.starts_with(b"FUJIFILMCCD-RAW") {
        return jpeg(be32(84)?, be32(88)?);
    }
    if data.starts_with(b"IIU\0") {
        let le16 =
            |o: usize| Some(u16::from_le_bytes(data.get(o..o + 2)?.try_into().ok()?) as usize);
        let le32 =
            |o: usize| Some(u32::from_le_bytes(data.get(o..o + 4)?.try_into().ok()?) as usize);
        let ifd = le32(4)?;
        for i in 0..le16(ifd)?.min(512) {
            let entry = ifd + 2 + 12 * i;
            if le16(entry)? == 0x2E {
                return jpeg(le32(entry + 8)?, le32(entry + 4)?);
            }
        }
        return None;
    }
    if data.get(4..8) == Some(b"ftyp") && data.get(8..12) == Some(b"crx ") {
        return cr3_largest_jpeg(data).and_then(|(start, len)| jpeg(start, len));
    }
    None
}

/// ISO BMFF boxes `(type, payload range)` in `data[range]`.
pub(crate) fn bmff_boxes(
    data: &[u8],
    range: std::ops::Range<usize>,
) -> Vec<([u8; 4], std::ops::Range<usize>)> {
    let mut out = Vec::new();
    let mut at = range.start;
    while at + 8 <= range.end {
        let size = u32::from_be_bytes(data[at..at + 4].try_into().unwrap()) as usize;
        let kind: [u8; 4] = data[at + 4..at + 8].try_into().unwrap();
        let (header, size) = match size {
            0 => (8, range.end - at),
            1 => match data.get(at + 8..at + 16) {
                Some(b) => (16, u64::from_be_bytes(b.try_into().unwrap()) as usize),
                None => break,
            },
            n => (8, n),
        };
        let Some(end) = at
            .checked_add(size)
            .filter(|&e| size >= header && e <= range.end)
        else {
            break;
        };
        out.push((kind, at + header..end));
        at = end;
    }
    out
}

/// CR3: `(offset, size)` of the first sample of the largest track whose
/// sample is a JPEG (track 1 holds the full-size camera JPEG).
fn cr3_largest_jpeg(data: &[u8]) -> Option<(usize, usize)> {
    let child = |range: std::ops::Range<usize>, kind: &[u8; 4]| {
        bmff_boxes(data, range)
            .into_iter()
            .find(|(k, _)| k == kind)
            .map(|(_, r)| r)
    };
    let be32 = |o: usize| Some(u32::from_be_bytes(data.get(o..o + 4)?.try_into().ok()?) as usize);
    let moov = child(0..data.len(), b"moov")?;
    let mut best: Option<(usize, usize)> = None;
    for (kind, trak) in bmff_boxes(data, moov) {
        if &kind != b"trak" {
            continue;
        }
        let Some(stbl) = child(trak, b"mdia")
            .and_then(|r| child(r, b"minf"))
            .and_then(|r| child(r, b"stbl"))
        else {
            continue;
        };
        // stsz: version/flags, sample_size, count, [sizes]
        let Some(size) = child(stbl.clone(), b"stsz").and_then(|r| match be32(r.start + 4)? {
            0 => be32(r.start + 12),
            n => Some(n),
        }) else {
            continue;
        };
        let offset = match child(stbl.clone(), b"co64") {
            Some(r) => data
                .get(r.start + 8..r.start + 16)
                .map(|b| u64::from_be_bytes(b.try_into().unwrap()) as usize),
            None => child(stbl, b"stco").and_then(|r| be32(r.start + 8)),
        };
        let Some(offset) = offset else { continue };
        if data.get(offset..offset + 3) == Some(&[0xFF, 0xD8, 0xFF][..])
            && best.is_none_or(|(_, s)| size > s)
        {
            best = Some((offset, size));
        }
    }
    best
}

/// The orientation LibRaw writes into the preview: the container's IFD0
/// `Orientation` mapped through `flip` (`"50132467"[v & 7]`, then
/// `"12435867"[flip]`), 1 without the tag.
fn raw_orientation(data: &[u8]) -> u32 {
    let value = exif::Reader::new()
        .continue_on_error(true)
        .read_from_container(&mut std::io::Cursor::new(tiff_magic(data)))
        .or_else(|e| e.distill_partial_result(|_| {}))
        .ok()
        .and_then(|e| {
            e.get_field(exif::Tag::Orientation, exif::In::PRIMARY)
                .and_then(|f| f.value.get_uint(0))
        });
    match value {
        None => 1,
        Some(v) => match v & 7 {
            0 => 8,
            o => o,
        },
    }
}

/// Olympus ORF bytes with the plain TIFF magic (`IIRO`/`IIRS`/`MMOR` →
/// `II*\0`/`MM\0*`), which EXIF readers require; other data unchanged.
pub fn tiff_magic(data: &[u8]) -> std::borrow::Cow<'_, [u8]> {
    let plain: &[u8] = match data.get(..4) {
        Some([b'I', b'I', b'R', b'O' | b'S']) => b"II*\0",
        Some(b"MMOR") => b"MM\0*",
        _ => return std::borrow::Cow::Borrowed(data),
    };
    let mut copy = data.to_vec();
    copy[..4].copy_from_slice(plain);
    std::borrow::Cow::Owned(copy)
}

/// The largest baseline/progressive JPEG referenced by a TIFF-based RAW's
/// IFDs (IFD chain, `SubIFDs`, `ExifIFD`): `JPEGInterchangeFormat` and
/// single-strip JPEG-compressed images, sized by their own SOF; the first
/// one wins a tie. Lossless JPEG (the raw data of CR2/DNG) is skipped.
pub fn embedded_jpeg(data: &[u8]) -> Option<std::ops::Range<usize>> {
    // ORF is TIFF with its own magic; only there the Olympus maker note is
    // read, so every other format keeps LibRaw's IFD-only choice.
    let (big, orf) = match data.get(..4)? {
        [b'I', b'I', 42, 0] => (false, false),
        [b'M', b'M', 0, 42] => (true, false),
        [b'I', b'I', b'R', b'O' | b'S'] => (false, true),
        [b'M', b'M', b'O', b'R'] => (true, true),
        _ => return None,
    };
    let u16_at = |o: usize| -> Option<u32> {
        let b: [u8; 2] = data.get(o..o + 2)?.try_into().ok()?;
        Some(u32::from(if big {
            u16::from_be_bytes(b)
        } else {
            u16::from_le_bytes(b)
        }))
    };
    let u32_at = |o: usize| -> Option<u32> {
        let b: [u8; 4] = data.get(o..o + 4)?.try_into().ok()?;
        Some(if big {
            u32::from_be_bytes(b)
        } else {
            u32::from_le_bytes(b)
        })
    };
    // (type, count, value offset) → the values as u32
    let values = |typ: u32, count: u32, at: usize| -> Vec<u32> {
        let size = match typ {
            3 => 2,
            4 | 13 => 4,
            _ => return Vec::new(),
        };
        let count = count.min(1024) as usize;
        let base = if size * count <= 4 {
            at
        } else {
            match u32_at(at) {
                Some(o) => o as usize,
                None => return Vec::new(),
            }
        };
        (0..count)
            .filter_map(|i| {
                if size == 2 {
                    u16_at(base + 2 * i)
                } else {
                    u32_at(base + 4 * i)
                }
            })
            .collect()
    };
    let mut best: Option<(u64, std::ops::Range<usize>)> = None;
    let mut consider = |offset: u32, length: u32| {
        let (start, len) = (offset as usize, length as usize);
        let Some(jpeg) = data.get(start..start.saturating_add(len)) else {
            return;
        };
        if let Some((w, h)) = jpeg_sof_size(jpeg) {
            let area = u64::from(w) * u64::from(h);
            if best.as_ref().is_none_or(|(a, _)| area > *a) {
                best = Some((area, start..start + len));
            }
        }
    };
    let mut queue = vec![u32_at(4)? as usize];
    let mut seen = std::collections::HashSet::new();
    while let Some(ifd) = queue.pop() {
        if ifd == 0 || !seen.insert(ifd) || seen.len() > 64 {
            continue;
        }
        let Some(count) = u16_at(ifd) else { continue };
        let (mut jif, mut jif_len) = (None, None);
        let (mut strips, mut strip_counts, mut compression) = (Vec::new(), Vec::new(), 0);
        let mut children = Vec::new();
        let mut maker_note = None;
        for i in 0..count as usize {
            let at = ifd + 2 + 12 * i;
            let (Some(tag), Some(typ), Some(n)) = (u16_at(at), u16_at(at + 2), u32_at(at + 4))
            else {
                break;
            };
            let v = values(typ, n, at + 8);
            match tag {
                259 => compression = v.first().copied().unwrap_or(0),
                273 => strips = v,
                279 => strip_counts = v,
                513 => jif = v.first().copied(),
                514 => jif_len = v.first().copied(),
                330 | 34665 => children.extend(v.iter().map(|&o| o as usize)),
                37500 if orf && n > 16 => maker_note = u32_at(at + 8).map(|o| o as usize),
                _ => {}
            }
        }
        if let Some(note) = maker_note {
            for (offset, length) in olympus_previews(data, note, big, &u16_at, &u32_at) {
                consider(offset, length);
            }
        }
        if let (Some(o), Some(l)) = (jif, jif_len) {
            consider(o, l);
        }
        if matches!(compression, 6 | 7) && strips.len() == 1 && strip_counts.len() == 1 {
            consider(strips[0], strip_counts[0]);
        }
        let next = u32_at(ifd + 2 + 12 * count as usize).unwrap_or(0) as usize;
        // depth-first in file order: next IFD after this IFD's children
        queue.push(next);
        queue.extend(children.into_iter().rev());
    }
    best.map(|(_, range)| range)
}

/// The JPEGs an Olympus maker note points to, like LibRaw: `ThumbnailImage`
/// (0x0100) and CameraSettings' (0x2020) `PreviewImageStart`/`Length`
/// (0x0101/0x0102). Offsets are relative to the note, or to the TIFF header
/// for the oldest `OLYMP\0` form; a note in the other byte order is skipped.
fn olympus_previews(
    data: &[u8],
    note: usize,
    big: bool,
    u16_at: &dyn Fn(usize) -> Option<u32>,
    u32_at: &dyn Fn(usize) -> Option<u32>,
) -> Vec<(u32, u32)> {
    let order: &[u8] = if big { b"MM" } else { b"II" };
    let head = data.get(note..note + 16).unwrap_or_default();
    let (ifd, base) = if head.starts_with(b"OM SYSTEM\0") && &head[12..14] == order {
        (note + 16, note)
    } else if head.starts_with(b"OLYMPUS\0") && &head[8..10] == order {
        (note + 12, note)
    } else if head.starts_with(b"OLYMP\0") {
        (note + 8, 0)
    } else {
        return Vec::new();
    };
    let base = base as u32;
    let entries = |ifd: usize| {
        let count = u16_at(ifd).unwrap_or(0).min(512) as usize;
        (0..count).filter_map(move |i| {
            let at = ifd + 2 + 12 * i;
            Some((u16_at(at)?, u32_at(at + 4)?, u32_at(at + 8)?))
        })
    };
    let mut found = Vec::new();
    for (tag, n, value) in entries(ifd) {
        match tag {
            0x0100 if n > 4 => found.push((base.saturating_add(value), n)),
            0x2020 => {
                let (mut start, mut length) = (None, None);
                for (tag, _, value) in entries(base.saturating_add(value) as usize) {
                    match tag {
                        0x0101 => start = Some(value),
                        0x0102 => length = Some(value),
                        _ => {}
                    }
                }
                if let (Some(start), Some(length)) = (start, length) {
                    found.push((base.saturating_add(start), length));
                }
            }
            _ => {}
        }
    }
    found
}

/// Width and height from a JPEG's SOF0/1/2 marker; `None` for other (e.g.
/// lossless) JPEGs or broken data.
fn jpeg_sof_size(jpeg: &[u8]) -> Option<(u32, u32)> {
    if !jpeg.starts_with(&[0xFF, 0xD8]) {
        return None;
    }
    let mut i = 2;
    while i + 4 <= jpeg.len() {
        if jpeg[i] != 0xFF {
            return None;
        }
        let marker = jpeg[i + 1];
        if marker == 0xFF {
            i += 1;
            continue;
        }
        let len = usize::from(u16::from_be_bytes([jpeg[i + 2], jpeg[i + 3]]));
        match marker {
            0xC0..=0xC2 => {
                let h = u16::from_be_bytes([*jpeg.get(i + 5)?, *jpeg.get(i + 6)?]);
                let w = u16::from_be_bytes([*jpeg.get(i + 7)?, *jpeg.get(i + 8)?]);
                return (w > 0 && h > 0).then_some((u32::from(w), u32::from(h)));
            }
            0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF | 0xDA | 0xD9 => return None,
            _ => i += 2 + len,
        }
    }
    None
}

impl OpenedImage {
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn container(&self) -> Container {
        self.container
    }

    /// `image.size` (stored orientation).
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// `image.getexif().get(Orientation, 1)` (any value; only 2–8 transform).
    pub fn orientation(&self) -> u32 {
        self.orientation
    }

    /// The raw file bytes (empty for HEIF and RAW previews).
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// Decodes at full size (`image.load()`).
    pub fn decode(&self) -> Result<DynamicImage, DecodeError> {
        self.decode_scaled(1)
    }

    /// `image.draft("RGB", size)` then `load()`: JPEGs decode at the largest
    /// DCT scale 1/8…1 that still covers `size`; other formats ignore it.
    pub fn decode_draft(&self, size: (u32, u32)) -> Result<DynamicImage, DecodeError> {
        self.decode_scaled(self.draft_scale(size))
    }

    /// Decode a JPEG preview with DCT scaling. This also covers embedded
    /// RAW JPEGs. Already decoded previews and other formats keep their
    /// usual decode path.
    pub(crate) fn decode_preview(&self, size: (u32, u32)) -> Result<DynamicImage, DecodeError> {
        self.decode_scaled(self.preview_scale(size))
    }

    /// `image.draft("L", size)` then `load()`: like [`Self::decode_draft`],
    /// but a YCbCr/RGB JPEG decodes straight to grayscale (Pillow switches
    /// the raw mode to `L`, so libjpeg returns the luma). Other formats
    /// decode in their own mode (the caller converts to `L`).
    pub fn decode_draft_gray(&self, size: (u32, u32)) -> Result<DynamicImage, DecodeError> {
        // RAW previews: Python loaded them in RGB already (F102), so
        // `draft("L")` changes nothing there either.
        if self.container != Container::Jpeg || self.loaded {
            return self.decode_draft(size);
        }
        decode_jpeg_mode(&self.data, self.draft_scale(size), true).map_err(|message| {
            DecodeError::Decode {
                path: self.path.clone(),
                message,
            }
        })
    }

    /// Pillow's `JpegImageFile.draft` scale: `min(w // rw, h // rh)` rounded
    /// down to 8, 4, 2 or 1 (1 for other formats and for RAW previews,
    /// which Python has already loaded).
    pub fn draft_scale(&self, (rw, rh): (u32, u32)) -> u32 {
        if self.loaded {
            return 1;
        }
        self.preview_scale((rw, rh))
    }

    /// The DCT scale [`Self::decode_preview`] uses for `size`: the draft
    /// scale, but also for RAW embedded JPEG previews (L4).
    pub fn preview_scale(&self, (rw, rh): (u32, u32)) -> u32 {
        if self.container != Container::Jpeg || rw == 0 || rh == 0 {
            return 1;
        }
        let scale = (self.width / rw).min(self.height / rh);
        [8, 4, 2, 1].into_iter().find(|&s| scale >= s).unwrap_or(1)
    }

    fn decode_scaled(&self, denom: u32) -> Result<DynamicImage, DecodeError> {
        let err = |message: String| DecodeError::Decode {
            path: self.path.clone(),
            message,
        };
        match self.container {
            Container::Jpeg => decode_jpeg(&self.data, denom).map_err(err),
            Container::Heif | Container::RawPreview => Ok(self
                .preview
                .clone()
                .expect("decoded when the file was opened")),
            Container::Other(format) => image::load_from_memory_with_format(&self.data, format)
                .map_err(|e| err(e.to_string())),
        }
    }
}

/// libjpeg-turbo decode at `1/denom` scale, in the mode Pillow opens the
/// file in: `L` for grayscale, `RGB` for YCbCr/RGB, `CMYK` (converted to RGB
/// with Pillow's rules) for CMYK/YCCK.
fn decode_jpeg(data: &[u8], denom: u32) -> Result<DynamicImage, String> {
    decode_jpeg_mode(data, denom, false)
}

/// [`decode_jpeg`]; with `gray`, YCbCr/RGB files decode to grayscale.
fn decode_jpeg_mode(data: &[u8], denom: u32, gray: bool) -> Result<DynamicImage, String> {
    let mut d = Decompressor::new().map_err(|e| e.to_string())?;
    let header = d.read_header(data).map_err(|e| e.to_string())?;
    let factor = ScalingFactor::new(1, denom as usize);
    d.set_scaling_factor(factor).map_err(|e| e.to_string())?;
    let scaled = header.scaled(factor);
    let (w, h) = (scaled.width, scaled.height);
    let format = match header.colorspace {
        Colorspace::Gray => PixelFormat::GRAY,
        Colorspace::CMYK | Colorspace::YCCK => PixelFormat::CMYK,
        _ if gray => PixelFormat::GRAY,
        _ => PixelFormat::RGB,
    };
    let channels = format.size();
    let mut pixels = vec![0u8; w * h * channels];
    d.decompress(
        data,
        TjImage {
            pixels: pixels.as_mut_slice(),
            width: w,
            pitch: w * channels,
            height: h,
            format,
        },
    )
    .map_err(|e| pillow_jpeg_error(e.to_string()))?;
    let (w32, h32) = (w as u32, h as u32);
    Ok(match format {
        PixelFormat::GRAY => {
            DynamicImage::ImageLuma8(GrayImage::from_raw(w32, h32, pixels).expect("size"))
        }
        PixelFormat::CMYK => DynamicImage::ImageRgb8(cmyk_to_rgb(w32, h32, &pixels)),
        _ => DynamicImage::ImageRgb8(RgbImage::from_raw(w32, h32, pixels).expect("size")),
    })
}

/// libjpeg's error as Pillow words it: a file that ends early is Pillow's
/// `image file is truncated (0 bytes not processed)` (the JPEG decoder
/// consumes everything it was given, so the count is 0).
fn pillow_jpeg_error(message: String) -> String {
    if message.contains("Premature end of JPEG file") {
        return "image file is truncated (0 bytes not processed)".into();
    }
    message
}

/// `cv2.imdecode(buf, cv2.IMREAD_COLOR)` for a JPEG: libjpeg-turbo straight
/// to 3 channels (gray replicated), full scale. `None` when it fails.
/// (OpenCV would also apply EXIF orientation; the ffmpeg-written frames
/// this decodes carry none.)
pub fn decode_jpeg_color(data: &[u8]) -> Option<RgbImage> {
    let mut d = Decompressor::new().ok()?;
    let header = d.read_header(data).ok()?;
    let (w, h) = (header.width, header.height);
    let mut pixels = vec![0u8; w * h * 3];
    d.decompress(
        data,
        TjImage {
            pixels: pixels.as_mut_slice(),
            width: w,
            pitch: w * 3,
            height: h,
            format: PixelFormat::RGB,
        },
    )
    .ok()?;
    RgbImage::from_raw(w as u32, h as u32, pixels)
}

/// Pillow opens CMYK JPEGs with rawmode `CMYK;I` (Adobe's inverted values)
/// and converts with `cmyk2rgb`: `nk = 255 - k`, `c' = clip(nk - c·nk/255)`.
fn cmyk_to_rgb(w: u32, h: u32, cmyk: &[u8]) -> RgbImage {
    let internal: Vec<u8> = cmyk.iter().map(|v| 255 - v).collect();
    cmyk_internal_to_rgb(w, h, &internal)
}

/// A CMYK JPEG in Pillow's `CMYK` mode (libjpeg's inverted Adobe values
/// flipped back, `CMYK;I`), full scale; `None` for other JPEGs. Pillow
/// resizes such images in CMYK and converts to RGB afterwards.
pub(crate) fn decode_jpeg_cmyk(data: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let mut d = Decompressor::new().ok()?;
    let header = d.read_header(data).ok()?;
    if !matches!(header.colorspace, Colorspace::CMYK | Colorspace::YCCK) {
        return None;
    }
    let (w, h) = (header.width, header.height);
    let mut pixels = vec![0u8; w * h * 4];
    d.decompress(
        data,
        TjImage {
            pixels: pixels.as_mut_slice(),
            width: w,
            pitch: w * 4,
            height: h,
            format: PixelFormat::CMYK,
        },
    )
    .ok()?;
    for v in &mut pixels {
        *v = 255 - *v;
    }
    Some((w as u32, h as u32, pixels))
}

/// Pillow's `cmyk2rgb` on `CMYK`-mode values.
pub(crate) fn cmyk_internal_to_rgb(w: u32, h: u32, cmyk: &[u8]) -> RgbImage {
    let muldiv255 = |a: i32, b: i32| {
        let t = a * b + 128;
        ((t >> 8) + t) >> 8
    };
    let mut out = Vec::with_capacity(cmyk.len() / 4 * 3);
    for px in cmyk.as_chunks::<4>().0 {
        let [c, m, y, k] = [px[0], px[1], px[2], px[3]].map(i32::from);
        let nk = 255 - k;
        for v in [c, m, y] {
            out.push((nk - muldiv255(v, nk)).clamp(0, 255) as u8);
        }
    }
    RgbImage::from_raw(w, h, out).expect("size")
}

/// Pillow's `getexif()` orientation: EXIF IFD0 tag 0x0112, else the XMP
/// `tiff:Orientation` (`r'tiff:Orientation(="|>)([0-9])'`); 1 without either.
fn orientation(container: Container, data: &[u8]) -> u32 {
    // Pillow reads EXIF leniently; kamadak-exif keeps what it parsed before
    // a non-fatal error (e.g. a sub-IFD with a "next IFD" pointer, F81).
    let exif = exif::Reader::new()
        .continue_on_error(true)
        .read_from_container(&mut std::io::Cursor::new(data))
        .or_else(|e| e.distill_partial_result(|_| {}))
        .ok()
        .and_then(|e| {
            e.get_field(exif::Tag::Orientation, exif::In::PRIMARY)
                .and_then(|f| f.value.get_uint(0))
        });
    if let Some(value) = exif {
        return value;
    }
    xmp_packet(container, data)
        .and_then(|xmp| xmp_orientation(&xmp))
        .unwrap_or(1)
}

fn xmp_orientation(xmp: &[u8]) -> Option<u32> {
    const KEY: &[u8] = b"tiff:Orientation";
    let mut i = 0;
    while let Some(pos) = find(&xmp[i..], KEY) {
        let at = i + pos + KEY.len();
        let rest = &xmp[at..];
        let digit = if rest.starts_with(b"=\"") {
            rest.get(2)
        } else if rest.starts_with(b">") {
            rest.get(1)
        } else {
            None
        };
        if let Some(d) = digit.filter(|d| d.is_ascii_digit()) {
            return Some(u32::from(d - b'0'));
        }
        i = at;
    }
    None
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// The XMP packet Pillow puts in `info["xmp"]` / `info["XML:com.adobe.xmp"]`:
/// JPEG APP1 `http://ns.adobe.com/xap/1.0/`, PNG `iTXt`/`tEXt`
/// `XML:com.adobe.xmp`, WebP `XMP ` chunk.
fn xmp_packet(container: Container, data: &[u8]) -> Option<Vec<u8>> {
    match container {
        Container::Jpeg => jpeg_xmp(data),
        Container::Other(ImageFormat::Png) => png_xmp(data),
        Container::Other(ImageFormat::WebP) => webp_xmp(data),
        _ => None,
    }
}

fn jpeg_xmp(data: &[u8]) -> Option<Vec<u8>> {
    const NS: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
    let mut i = 2;
    while i + 4 <= data.len() && data[i] == 0xFF {
        let marker = data[i + 1];
        if marker == 0xD9 || marker == 0xDA {
            break;
        }
        let len = usize::from(u16::from_be_bytes([data[i + 2], data[i + 3]]));
        let seg = data.get(i + 4..i + 2 + len)?;
        if marker == 0xE1 && seg.starts_with(NS) {
            return Some(seg[NS.len()..].to_vec());
        }
        i += 2 + len;
    }
    None
}

fn png_xmp(data: &[u8]) -> Option<Vec<u8>> {
    const KEY: &[u8] = b"XML:com.adobe.xmp\0";
    let mut i = 8;
    while i + 8 <= data.len() {
        let len = u32::from_be_bytes(data[i..i + 4].try_into().ok()?) as usize;
        let kind = &data[i + 4..i + 8];
        let body = data.get(i + 8..i + 8 + len)?;
        if (kind == b"iTXt" || kind == b"tEXt") && body.starts_with(KEY) {
            let rest = &body[KEY.len()..];
            if kind == b"tEXt" {
                return Some(rest.to_vec());
            }
            // iTXt: compression flag, method, language\0, translated\0, text
            // (compressed iTXt is rare for XMP; Pillow inflates it, we skip it).
            if rest.first() != Some(&0) {
                return None;
            }
            let mut parts = rest[2..].splitn(3, |&b| b == 0);
            parts.next();
            parts.next();
            return parts.next().map(<[u8]>::to_vec);
        }
        if kind == b"IEND" {
            break;
        }
        i += 12 + len;
    }
    None
}

fn webp_xmp(data: &[u8]) -> Option<Vec<u8>> {
    let mut i = 12;
    while i + 8 <= data.len() {
        let len = u32::from_le_bytes(data[i + 4..i + 8].try_into().ok()?) as usize;
        let body = data.get(i + 8..i + 8 + len)?;
        if &data[i..i + 4] == b"XMP " {
            return Some(body.to_vec());
        }
        i += 8 + len + (len & 1);
    }
    None
}

/// `ImageOps.exif_transpose` for `orientation` (2–8; others: unchanged).
pub fn exif_transpose(img: DynamicImage, orientation: u32) -> DynamicImage {
    match orientation {
        2 => img.fliph(),
        3 => img.rotate180(),
        4 => img.flipv(),
        // TRANSPOSE: (x, y) → (y, x)
        5 => img.rotate90().fliph(),
        // ROTATE_270 (counter-clockwise) = 90° clockwise
        6 => img.rotate90(),
        // TRANSVERSE: (x, y) → (h-1-y, w-1-x)
        7 => img.rotate270().fliph(),
        // ROTATE_90 (counter-clockwise)
        8 => img.rotate270(),
        _ => img,
    }
}

/// `image.convert("RGB")` with Pillow's rules for the decoded modes: gray is
/// replicated, alpha dropped (no compositing), `I;16` clipped at 255, 16-bit
/// RGB(A) and gray + alpha reduced to their high bytes.
pub fn pillow_convert_rgb(img: &DynamicImage) -> RgbImage {
    let (w, h) = (img.width(), img.height());
    let from = |px: Vec<u8>| RgbImage::from_raw(w, h, px).expect("size");
    match img {
        DynamicImage::ImageRgb8(i) => i.clone(),
        DynamicImage::ImageRgba8(i) => from(i.pixels().flat_map(|p| [p[0], p[1], p[2]]).collect()),
        DynamicImage::ImageLuma8(i) => from(i.pixels().flat_map(|p| [p[0]; 3]).collect()),
        DynamicImage::ImageLumaA8(i) => from(i.pixels().flat_map(|p| [p[0]; 3]).collect()),
        DynamicImage::ImageLuma16(i) => {
            from(i.pixels().flat_map(|p| [p[0].min(255) as u8; 3]).collect())
        }
        // PNG gray + alpha 16-bit opens as 8-bit `LA` (`LA;16B`, high bytes)
        DynamicImage::ImageLumaA16(i) => {
            from(i.pixels().flat_map(|p| [(p[0] >> 8) as u8; 3]).collect())
        }
        DynamicImage::ImageRgb16(i) => from(
            i.pixels()
                .flat_map(|p| [p[0], p[1], p[2]].map(|c| (c >> 8) as u8))
                .collect(),
        ),
        DynamicImage::ImageRgba16(i) => from(
            i.pixels()
                .flat_map(|p| [p[0], p[1], p[2]].map(|c| (c >> 8) as u8))
                .collect(),
        ),
        other => other.to_rgb8(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny_jpeg(w: u32, h: u32) -> Vec<u8> {
        let img = DynamicImage::ImageRgb8(RgbImage::new(w, h));
        let mut out = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut out), ImageFormat::Jpeg)
            .unwrap();
        out
    }

    /// F359: RAF's header pointer, RW2's `JpgFromRaw` and CR3's largest JPEG
    /// track are found; other bytes there are not taken for a JPEG.
    #[test]
    fn container_preview_jpeg_reads_raf_rw2_and_cr3() {
        let jpeg = tiny_jpeg(32, 16);
        let len = jpeg.len() as u32;

        let mut raf = b"FUJIFILMCCD-RAW 0201FF383501".to_vec();
        raf.resize(84, 0);
        raf.extend(100u32.to_be_bytes());
        raf.extend(len.to_be_bytes());
        raf.resize(100, 0);
        raf.extend(&jpeg);
        assert_eq!(container_preview_jpeg(&raf), Some(100..100 + jpeg.len()));
        raf[100] = 0;
        assert_eq!(container_preview_jpeg(&raf), None);

        // IIU\0, IFD0 at 8 with one UNDEFINED entry 0x2E → the JPEG at 26
        let mut rw2 = b"IIU\0".to_vec();
        rw2.extend(8u32.to_le_bytes());
        rw2.extend(1u16.to_le_bytes());
        rw2.extend(0x2Eu16.to_le_bytes());
        rw2.extend(7u16.to_le_bytes());
        rw2.extend(len.to_le_bytes());
        rw2.extend(26u32.to_le_bytes());
        rw2.extend(0u32.to_le_bytes());
        assert_eq!(rw2.len(), 26);
        rw2.extend(&jpeg);
        assert_eq!(container_preview_jpeg(&rw2), Some(26..26 + jpeg.len()));

        // ftyp crx | moov(trak(mdia(minf(stbl(stsz, co64)))) ×2) | mdat:
        // a small JPEG track, then a larger one, then a non-JPEG track.
        let bx = |kind: &[u8; 4], payload: Vec<u8>| {
            let mut out = ((payload.len() + 8) as u32).to_be_bytes().to_vec();
            out.extend(kind);
            out.extend(payload);
            out
        };
        let trak = |offset: u64, size: u32| {
            let mut stsz = vec![0; 4];
            stsz.extend(size.to_be_bytes());
            stsz.extend(1u32.to_be_bytes());
            let mut co64 = vec![0; 4];
            co64.extend(1u32.to_be_bytes());
            co64.extend(offset.to_be_bytes());
            let stbl = bx(b"stbl", [bx(b"stsz", stsz), bx(b"co64", co64)].concat());
            bx(b"trak", bx(b"mdia", bx(b"minf", stbl)))
        };
        let small = tiny_jpeg(8, 8);
        let ftyp = bx(b"ftyp", b"crx \0\0\0\x01".to_vec());
        let moov_len = 8 + 3 * trak(0, 0).len();
        let mdat_at = (ftyp.len() + moov_len + 8) as u64;
        let large_at = mdat_at + small.len() as u64;
        let other_at = large_at + jpeg.len() as u64;
        let moov = bx(
            b"moov",
            [
                trak(mdat_at, small.len() as u32),
                trak(large_at, len),
                trak(other_at, 1000),
            ]
            .concat(),
        );
        let mut cr3 = [ftyp, moov].concat();
        cr3.extend(bx(
            b"mdat",
            [small.clone(), jpeg.clone(), vec![0; 1000]].concat(),
        ));
        let large_at = large_at as usize;
        assert_eq!(
            container_preview_jpeg(&cr3),
            Some(large_at..large_at + jpeg.len())
        );

        assert_eq!(container_preview_jpeg(&jpeg), None);
        assert_eq!(container_preview_jpeg(b"II*\0\x08\0\0\0"), None);
    }

    /// A little-endian TIFF: IFD0 with a `JPEGInterchangeFormat` preview,
    /// a SubIFD with a larger JPEG strip, and a SubIFD with an even larger
    /// lossless (SOF3) JPEG that must be skipped.
    #[test]
    fn embedded_jpeg_picks_largest_lossy_preview() {
        let jpeg = |w: u32, h: u32| {
            let img = DynamicImage::ImageRgb8(RgbImage::new(w, h));
            let mut out = Vec::new();
            img.write_to(&mut std::io::Cursor::new(&mut out), ImageFormat::Jpeg)
                .unwrap();
            out
        };
        let small = jpeg(16, 8);
        let large = jpeg(64, 32);
        // SOI + SOF3 (lossless) declaring 4000x3000
        let lossless = vec![
            0xFF, 0xD8, 0xFF, 0xC3, 0, 11, 8, 0x0B, 0xB8, 0x0F, 0xA0, 1, 1, 0x11, 0, 0xFF, 0xD9,
        ];
        let entry = |tag: u16, typ: u16, value: u32| {
            let mut e = Vec::new();
            e.extend(tag.to_le_bytes());
            e.extend(typ.to_le_bytes());
            e.extend(1u32.to_le_bytes());
            e.extend(value.to_le_bytes());
            e
        };
        let ifd = |entries: Vec<Vec<u8>>| {
            let mut out = (entries.len() as u16).to_le_bytes().to_vec();
            for e in entries {
                out.extend(e);
            }
            out.extend(0u32.to_le_bytes());
            out
        };
        // layout: header(8) | IFD0 | SubIFD A | SubIFD B | small | large | lossless
        const IFD_LEN: u32 = 2 + 3 * 12 + 4;
        let ifd0_at = 8u32;
        let sub_a_at = ifd0_at + IFD_LEN;
        let sub_b_at = sub_a_at + IFD_LEN;
        let small_at = sub_b_at + IFD_LEN;
        let large_at = small_at + small.len() as u32;
        let lossless_at = large_at + large.len() as u32;
        let mut data = vec![b'I', b'I', 42, 0];
        data.extend(ifd0_at.to_le_bytes());
        data.extend(ifd(vec![
            entry(330, 4, sub_a_at), // one SubIFD (B is chained after A)
            entry(513, 4, small_at),
            entry(514, 4, small.len() as u32),
        ]));
        let mut sub_a = ifd(vec![
            entry(259, 3, 7),
            entry(273, 4, large_at),
            entry(279, 4, large.len() as u32),
        ]);
        let n = sub_a.len();
        sub_a[n - 4..].copy_from_slice(&sub_b_at.to_le_bytes());
        data.extend(sub_a);
        data.extend(ifd(vec![
            entry(259, 3, 7),
            entry(273, 4, lossless_at),
            entry(279, 4, lossless.len() as u32),
        ]));
        assert_eq!(data.len() as u32, small_at);
        data.extend(&small);
        data.extend(&large);
        data.extend(&lossless);
        let range = embedded_jpeg(&data).unwrap();
        assert_eq!(&data[range], &large[..]);
        assert_eq!(embedded_jpeg(b"not a tiff"), None);
    }

    /// VERIFY-2: ORF (own TIFF magic) keeps its large preview in the Olympus
    /// maker note's CameraSettings, relative to the note, as LibRaw reads it.
    /// Plain TIFF RAW ignores maker notes, so its choice is unchanged.
    #[test]
    fn embedded_jpeg_reads_olympus_maker_note_preview() {
        let jpeg = |w: u32, h: u32| {
            let mut out = Vec::new();
            DynamicImage::ImageRgb8(RgbImage::new(w, h))
                .write_to(&mut std::io::Cursor::new(&mut out), ImageFormat::Jpeg)
                .unwrap();
            out
        };
        let (small, large) = (jpeg(16, 8), jpeg(64, 32));
        let entry = |tag: u16, typ: u16, count: u32, value: u32| {
            let mut e = Vec::new();
            e.extend(tag.to_le_bytes());
            e.extend(typ.to_le_bytes());
            e.extend(count.to_le_bytes());
            e.extend(value.to_le_bytes());
            e
        };
        let ifd = |entries: Vec<Vec<u8>>| {
            let mut out = (entries.len() as u16).to_le_bytes().to_vec();
            out.extend(entries.concat());
            out.extend(0u32.to_le_bytes());
            out
        };
        let ifd_len = |n: u32| 2 + 12 * n + 4;
        // header | IFD0 | Exif IFD | note (header, maker IFD, CameraSettings) | small | large
        let exif_at = 8 + ifd_len(3);
        let note_at = exif_at + ifd_len(1);
        let note_len = 16 + ifd_len(1) + ifd_len(3);
        let small_at = note_at + note_len;
        let large_at = small_at + small.len() as u32;
        let mut data = b"IIRO".to_vec();
        data.extend(8u32.to_le_bytes());
        data.extend(ifd(vec![
            entry(34665, 4, 1, exif_at),
            entry(513, 4, 1, small_at),
            entry(514, 4, 1, small.len() as u32),
        ]));
        data.extend(ifd(vec![entry(37500, 7, note_len, note_at)]));
        data.extend(b"OM SYSTEM\0\0\0II\x04\0");
        let settings = 16 + ifd_len(1); // relative to the note
        data.extend(ifd(vec![entry(0x2020, 13, 1, settings)]));
        data.extend(ifd(vec![
            entry(0x0100, 4, 1, 1),
            entry(0x0101, 4, 1, large_at - note_at),
            entry(0x0102, 4, 1, large.len() as u32),
        ]));
        assert_eq!(data.len() as u32, small_at);
        data.extend(&small);
        data.extend(&large);
        let range = embedded_jpeg(&data).unwrap();
        assert_eq!(&data[range], &large[..]);
        let plain = tiff_magic(&data);
        assert_eq!(&plain[..4], b"II*\0");
        assert_eq!(&data[embedded_jpeg(&plain).unwrap()], &small[..]);
        assert!(matches!(
            tiff_magic(b"II*\0"),
            std::borrow::Cow::Borrowed(_)
        ));
    }

    /// L4: a RAW embedded JPEG keeps Python's full-size `decode`/`draft`
    /// (pHash, parity) and scales only through `decode_preview`; rawler's
    /// already decoded previews never scale.
    #[test]
    fn raw_preview_scales_only_through_decode_preview() {
        use image::GenericImageView;
        let img = DynamicImage::ImageRgb8(RgbImage::from_fn(1600, 800, |x, y| {
            image::Rgb([(x % 256) as u8, (y % 256) as u8, ((x + y) % 256) as u8])
        }));
        let mut jpeg = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut jpeg), ImageFormat::Jpeg)
            .unwrap();
        let mut opened = open_bytes(Path::new("preview.dng"), jpeg).unwrap();
        opened.loaded = true; // as `open_raw` leaves it
        assert_eq!(opened.draft_scale((400, 200)), 1);
        assert_eq!(opened.preview_scale((400, 200)), 4);
        assert_eq!(opened.preview_scale((0, 200)), 1);
        assert_eq!(opened.decode().unwrap().dimensions(), (1600, 800));
        assert_eq!(
            opened.decode_draft((400, 200)).unwrap().dimensions(),
            (1600, 800)
        );
        assert_eq!(
            opened.decode_preview((400, 200)).unwrap().dimensions(),
            (400, 200)
        );

        let fallback = OpenedImage {
            path: PathBuf::from("preview.cr3"),
            container: Container::RawPreview,
            width: 64,
            height: 32,
            orientation: 1,
            data: Vec::new(),
            preview: Some(DynamicImage::new_rgb8(64, 32)),
            loaded: true,
        };
        assert_eq!(fallback.preview_scale((8, 4)), 1);
        assert_eq!(
            fallback.decode_preview((8, 4)).unwrap().dimensions(),
            (64, 32)
        );
    }

    #[test]
    fn transpose_matches_pillow_definitions() {
        // 3×2 image with distinct pixels: value = 10·y + x.
        let src = DynamicImage::ImageLuma8(GrayImage::from_fn(3, 2, |x, y| {
            image::Luma([(10 * y + x) as u8])
        }));
        let px = |img: &DynamicImage, x: u32, y: u32| img.as_luma8().unwrap().get_pixel(x, y)[0];
        let t = exif_transpose(src.clone(), 5); // TRANSPOSE
        assert_eq!((t.width(), t.height()), (2, 3));
        assert_eq!(px(&t, 1, 2), px(&src, 2, 1));
        let t = exif_transpose(src.clone(), 7); // TRANSVERSE
        assert_eq!(px(&t, 0, 0), px(&src, 2, 1));
        assert_eq!(px(&t, 1, 2), px(&src, 0, 0));
        let t = exif_transpose(src.clone(), 6); // ROTATE_270 (ccw) = cw 90
        assert_eq!(px(&t, 1, 0), px(&src, 0, 0));
        let t = exif_transpose(src.clone(), 8); // ROTATE_90 (ccw)
        assert_eq!(px(&t, 0, 2), px(&src, 0, 0));
        assert_eq!(exif_transpose(src.clone(), 9), src);
    }

    #[test]
    fn xmp_orientation_pattern() {
        assert_eq!(xmp_orientation(br#"<x tiff:Orientation="6"/>"#), Some(6));
        assert_eq!(
            xmp_orientation(b"<tiff:Orientation>3</tiff:Orientation>"),
            Some(3)
        );
        assert_eq!(
            xmp_orientation(b"tiff:Orientation=6 tiff:Orientation=\"8\""),
            Some(8)
        );
        assert_eq!(xmp_orientation(b"none"), None);
    }

    #[test]
    fn cmyk_white_and_black() {
        // Adobe-inverted storage: 255 = no ink.
        let img = cmyk_to_rgb(2, 1, &[255, 255, 255, 255, 255, 255, 255, 0]);
        assert_eq!(img.as_raw(), &[255, 255, 255, 0, 0, 0]);
    }

    #[test]
    fn convert_rgb_modes() {
        let l16 = DynamicImage::ImageLuma16(
            image::ImageBuffer::from_raw(2, 1, vec![100u16, 300]).unwrap(),
        );
        assert_eq!(
            pillow_convert_rgb(&l16).as_raw(),
            &[100, 100, 100, 255, 255, 255]
        );
        let rgb16 = DynamicImage::ImageRgb16(
            image::ImageBuffer::from_raw(1, 1, vec![0x12ffu16, 0x0080, 0xff00]).unwrap(),
        );
        assert_eq!(pillow_convert_rgb(&rgb16).as_raw(), &[0x12, 0x00, 0xff]);
    }
}
