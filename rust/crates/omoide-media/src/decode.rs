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

/// How an opened file is decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Container {
    Jpeg,
    Heif,
    /// A RAW file's embedded preview (already decoded).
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
    })
}

/// rawpy's `extract_thumb()`: the embedded preview (rawler's largest
/// preview, else its thumbnail). Python opens a JPEG preview as a JPEG and
/// reads that JPEG's own EXIF; rawler hands back decoded pixels, so the
/// orientation is 1 and `draft` does nothing (PLAN.md §16 F81).
fn open_raw(path: &Path, data: Vec<u8>) -> Result<OpenedImage, DecodeError> {
    let err = |message: String| DecodeError::Decode {
        path: path.to_path_buf(),
        message,
    };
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
    })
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

    /// Pillow's `JpegImageFile.draft` scale: `min(w // rw, h // rh)` rounded
    /// down to 8, 4, 2 or 1 (1 for other formats).
    pub fn draft_scale(&self, (rw, rh): (u32, u32)) -> u32 {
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
    let mut d = Decompressor::new().map_err(|e| e.to_string())?;
    let header = d.read_header(data).map_err(|e| e.to_string())?;
    let factor = ScalingFactor::new(1, denom as usize);
    d.set_scaling_factor(factor).map_err(|e| e.to_string())?;
    let scaled = header.scaled(factor);
    let (w, h) = (scaled.width, scaled.height);
    let format = match header.colorspace {
        Colorspace::Gray => PixelFormat::GRAY,
        Colorspace::CMYK | Colorspace::YCCK => PixelFormat::CMYK,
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
    .map_err(|e| e.to_string())?;
    let (w32, h32) = (w as u32, h as u32);
    Ok(match format {
        PixelFormat::GRAY => {
            DynamicImage::ImageLuma8(GrayImage::from_raw(w32, h32, pixels).expect("size"))
        }
        PixelFormat::CMYK => DynamicImage::ImageRgb8(cmyk_to_rgb(w32, h32, &pixels)),
        _ => DynamicImage::ImageRgb8(RgbImage::from_raw(w32, h32, pixels).expect("size")),
    })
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
