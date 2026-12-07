//! Geotag writes into media files: `media_files.update_exif_gps` and
//! `api/media/geotagging.py::_write_block_reason`.
//!
//! Where the location goes ([`gps_target`]):
//! - JPEG and WebP: the EXIF block, rewritten in place (Python: piexif);
//! - PNG: its `eXIf` chunk;
//! - everything else (RAW, GIF, TIFF, BMP, HEIF/AVIF, videos, unknown): the
//!   XMP sidecar, like Python's RAW branch.
//!
//! Fixed here (PLAN.md §16.1, F103): Python re-saved every other format
//! with Pillow (animated GIFs lost their frames, multi-page TIFFs were
//! truncated, HEIC was re-encoded, PNG lost its text chunks, BMP got
//! nothing) and piexif rebuilt the whole EXIF block (unknown tags dropped,
//! maker-note offsets broken, a JFIF `APP0` replaced, the EXIF wiped on a
//! parse error). Here the existing TIFF block is kept byte for byte: a new
//! GPS IFD and a copy of IFD0 pointing at it are appended, and the header is
//! repointed, so no existing offset changes.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use crate::decode::is_raw_path;
use crate::xmp::{self, EnsureWritable, XmpError};

#[derive(Debug, thiserror::Error)]
pub enum GeotagError {
    /// `ensure_media_path_writable` refused (Python's `PermissionError`).
    #[error("{0}")]
    Permission(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// The container could not be edited (broken JPEG/WebP/PNG structure).
    #[error("{0}")]
    Format(String),
    #[error(transparent)]
    Xmp(#[from] XmpError),
}

/// Where [`update_exif_gps`] writes a location.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpsTarget {
    Jpeg,
    WebP,
    Png,
    /// The XMP sidecar (`xmp::sidecar_path`).
    Sidecar,
}

/// The target for `path`: RAW by suffix (like Python), otherwise by the
/// file's first bytes; unreadable files count as their suffix says.
pub fn gps_target(path: &Path) -> GpsTarget {
    if is_raw_path(path) {
        return GpsTarget::Sidecar;
    }
    let mut head = [0u8; 12];
    let read = std::fs::File::open(path)
        .and_then(|mut f| std::io::Read::read(&mut f, &mut head))
        .unwrap_or(0);
    if read >= 3 {
        return target_from_magic(&head[..read]);
    }
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "jpg" | "jpeg" | "jpe" | "jfif" => GpsTarget::Jpeg,
        "webp" => GpsTarget::WebP,
        "png" => GpsTarget::Png,
        _ => GpsTarget::Sidecar,
    }
}

fn target_from_magic(head: &[u8]) -> GpsTarget {
    if head.starts_with(&[0xFF, 0xD8]) {
        GpsTarget::Jpeg
    } else if head.len() >= 12 && &head[..4] == b"RIFF" && &head[8..12] == b"WEBP" {
        GpsTarget::WebP
    } else if head.starts_with(b"\x89PNG") {
        GpsTarget::Png
    } else {
        GpsTarget::Sidecar
    }
}

/// `_decimal_to_dms(value)`: `((deg, 1), (min, 1), (round(sec * 100), 100))`
/// with Python's half-to-even `round`.
pub fn decimal_to_dms(value: f64) -> [(u32, u32); 3] {
    let v = value.abs();
    let deg = v.trunc();
    let minutes_full = (v - deg) * 60.0;
    let minute = minutes_full.trunc();
    let sec = ((minutes_full - minute) * 60.0 * 100.0).round_ties_even();
    [(deg as u32, 1), (minute as u32, 1), (sec as u32, 100)]
}

/// `update_exif_gps(path, lon, lat)`: writes the location into the file
/// (JPEG/WebP EXIF, PNG `eXIf`) or its XMP sidecar. `ensure_writable` is
/// `ensure_media_path_writable` (checked for the sidecar only, like
/// Python; the API checks the file itself before calling).
pub fn update_exif_gps(
    path: &Path,
    lon: f64,
    lat: f64,
    ensure_writable: EnsureWritable<'_>,
) -> Result<GpsTarget, GeotagError> {
    let target = gps_target(path);
    if target == GpsTarget::Sidecar {
        xmp::write_gps_sidecar(path, lat, lon, ensure_writable)?;
        return Ok(target);
    }
    let data = std::fs::read(path)?;
    let gps = gps_entries(lat, lon);
    let updated = match target {
        GpsTarget::Jpeg => jpeg_with_gps(&data, &gps)?,
        GpsTarget::WebP => webp_with_gps(&data, &gps)?,
        GpsTarget::Png => png_with_gps(&data, &gps)?,
        GpsTarget::Sidecar => unreachable!(),
    };
    // In place like piexif (keeps the file's identity, ACLs and creation
    // time); the new bytes are complete before the file is opened.
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(path)?;
    file.write_all(&updated)?;
    Ok(target)
}

/// The four GPS tags piexif writes: refs as ASCII, coordinates as
/// RATIONAL[3].
struct GpsEntries {
    lat_ref: u8,
    lat: [(u32, u32); 3],
    lon_ref: u8,
    lon: [(u32, u32); 3],
}

fn gps_entries(lat: f64, lon: f64) -> GpsEntries {
    GpsEntries {
        lat_ref: if lat >= 0.0 { b'N' } else { b'S' },
        lat: decimal_to_dms(lat),
        lon_ref: if lon >= 0.0 { b'E' } else { b'W' },
        lon: decimal_to_dms(lon),
    }
}

// ---------------------------------------------------------------------------
// TIFF (EXIF) editing
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Order {
    big: bool,
}

impl Order {
    fn u16(self, b: &[u8], o: usize) -> Option<u16> {
        let a: [u8; 2] = b.get(o..o + 2)?.try_into().ok()?;
        Some(if self.big {
            u16::from_be_bytes(a)
        } else {
            u16::from_le_bytes(a)
        })
    }
    fn u32(self, b: &[u8], o: usize) -> Option<u32> {
        let a: [u8; 4] = b.get(o..o + 4)?.try_into().ok()?;
        Some(if self.big {
            u32::from_be_bytes(a)
        } else {
            u32::from_le_bytes(a)
        })
    }
    fn p16(self, v: u16) -> [u8; 2] {
        if self.big {
            v.to_be_bytes()
        } else {
            v.to_le_bytes()
        }
    }
    fn p32(self, v: u32) -> [u8; 4] {
        if self.big {
            v.to_be_bytes()
        } else {
            v.to_le_bytes()
        }
    }
}

const GPS_INFO: u16 = 0x8825;

/// Reads an IFD's raw 12-byte entries and its next-IFD pointer.
fn read_ifd(tiff: &[u8], order: Order, at: usize) -> Option<(Vec<[u8; 12]>, u32)> {
    let count = usize::from(order.u16(tiff, at)?);
    let mut entries = Vec::with_capacity(count);
    for i in 0..count {
        let start = at + 2 + 12 * i;
        entries.push(tiff.get(start..start + 12)?.try_into().ok()?);
    }
    let next = order.u32(tiff, at + 2 + 12 * count)?;
    Some((entries, next))
}

/// A TIFF block (as in an EXIF segment, without `Exif\0\0`) with the GPS
/// tags set. A missing or unreadable block is replaced by a big-endian one
/// holding only the location (Python wiped it the same way).
fn tiff_with_gps(tiff: Option<&[u8]>, gps: &GpsEntries) -> Vec<u8> {
    if let Some(edited) = tiff.and_then(|t| edit_tiff(t, gps)) {
        return edited;
    }
    let fresh: &[u8] = &[b'M', b'M', 0, 42, 0, 0, 0, 8, 0, 0, 0, 0, 0, 0]; // empty IFD0
    edit_tiff(fresh, gps).expect("an empty TIFF is editable")
}

fn edit_tiff(tiff: &[u8], gps: &GpsEntries) -> Option<Vec<u8>> {
    let order = match tiff.get(..4)? {
        [b'I', b'I', 42, 0] => Order { big: false },
        [b'M', b'M', 0, 42] => Order { big: true },
        _ => return None,
    };
    let ifd0_at = order.u32(tiff, 4)? as usize;
    let (ifd0, next) = read_ifd(tiff, order, ifd0_at)?;
    let tag_of = |e: &[u8; 12]| order.u16(e, 0).unwrap_or(0);
    // Existing GPS entries stay verbatim (their values don't move).
    let mut gps_entries: Vec<[u8; 12]> = ifd0
        .iter()
        .find(|e| tag_of(e) == GPS_INFO)
        .and_then(|e| order.u32(e, 8))
        .and_then(|at| read_ifd(tiff, order, at as usize))
        .map(|(entries, _)| entries)
        .unwrap_or_default();
    gps_entries.retain(|e| !(1..=4).contains(&tag_of(e)));

    let mut out = tiff.to_vec();
    if out.len() % 2 == 1 {
        out.push(0);
    }
    // New values first: two RATIONAL[3] blocks.
    let rational_block = |out: &mut Vec<u8>, dms: &[(u32, u32); 3]| -> u32 {
        let at = out.len() as u32;
        for (n, d) in dms {
            out.extend(order.p32(*n));
            out.extend(order.p32(*d));
        }
        at
    };
    let lat_at = rational_block(&mut out, &gps.lat);
    let lon_at = rational_block(&mut out, &gps.lon);
    let entry = |tag: u16, typ: u16, count: u32, value: [u8; 4]| -> [u8; 12] {
        let mut e = [0u8; 12];
        e[..2].copy_from_slice(&order.p16(tag));
        e[2..4].copy_from_slice(&order.p16(typ));
        e[4..8].copy_from_slice(&order.p32(count));
        e[8..].copy_from_slice(&value);
        e
    };
    gps_entries.push(entry(1, 2, 2, [gps.lat_ref, 0, 0, 0]));
    gps_entries.push(entry(2, 5, 3, order.p32(lat_at)));
    gps_entries.push(entry(3, 2, 2, [gps.lon_ref, 0, 0, 0]));
    gps_entries.push(entry(4, 5, 3, order.p32(lon_at)));
    gps_entries.sort_by_key(tag_of);
    let gps_at = out.len() as u32;
    write_ifd(&mut out, order, &gps_entries, 0);

    let mut new_ifd0: Vec<[u8; 12]> = ifd0.into_iter().filter(|e| tag_of(e) != GPS_INFO).collect();
    new_ifd0.push(entry(GPS_INFO, 4, 1, order.p32(gps_at)));
    new_ifd0.sort_by_key(tag_of);
    let new_ifd0_at = out.len() as u32;
    write_ifd(&mut out, order, &new_ifd0, next);
    out[4..8].copy_from_slice(&order.p32(new_ifd0_at));
    Some(out)
}

fn write_ifd(out: &mut Vec<u8>, order: Order, entries: &[[u8; 12]], next: u32) {
    out.extend(order.p16(entries.len() as u16));
    for e in entries {
        out.extend(e);
    }
    out.extend(order.p32(next));
}

// ---------------------------------------------------------------------------
// Containers
// ---------------------------------------------------------------------------

const EXIF_HEADER: &[u8] = b"Exif\0\0";

/// JPEG: the `APP1 Exif` segment is edited where it is; without one a new
/// segment goes after SOI and a leading JFIF `APP0`.
fn jpeg_with_gps(data: &[u8], gps: &GpsEntries) -> Result<Vec<u8>, GeotagError> {
    let broken = || GeotagError::Format("Wrong JPEG data.".into());
    if !data.starts_with(&[0xFF, 0xD8]) {
        return Err(broken());
    }
    // (start, end) of each marker segment before SOS
    let mut segments = Vec::new();
    let mut i = 2;
    loop {
        let marker = data.get(i..i + 2).ok_or_else(broken)?;
        if marker == [0xFF, 0xDA] {
            break;
        }
        let len = usize::from(u16::from_be_bytes(
            data.get(i + 2..i + 4)
                .ok_or_else(broken)?
                .try_into()
                .expect("2"),
        ));
        let end = i + 2 + len;
        if marker[0] != 0xFF || len < 2 || end > data.len() {
            return Err(broken());
        }
        segments.push((i, end));
        i = end;
    }
    let exif = segments
        .iter()
        .copied()
        .find(|&(s, e)| data[s + 1] == 0xE1 && e - s >= 10 && &data[s + 4..s + 10] == EXIF_HEADER);
    let (insert_at, skip_to, old_tiff) = match exif {
        Some((s, e)) => (s, e, Some(&data[s + 10..e])),
        None => {
            let after = segments
                .first()
                .filter(|&&(s, _)| data[s + 1] == 0xE0)
                .map_or(2, |&(_, e)| e);
            (after, after, None)
        }
    };
    let tiff = tiff_with_gps(old_tiff, gps);
    let payload_len = 2 + EXIF_HEADER.len() + tiff.len();
    let len = u16::try_from(payload_len)
        .map_err(|_| GeotagError::Format("EXIF block too large for a JPEG segment".into()))?;
    let mut out = Vec::with_capacity(data.len() + tiff.len() + 16);
    out.extend(&data[..insert_at]);
    out.extend([0xFF, 0xE1]);
    out.extend(len.to_be_bytes());
    out.extend(EXIF_HEADER);
    out.extend(&tiff);
    out.extend(&data[skip_to..]);
    Ok(out)
}

/// WebP: piexif's chunk logic (`_webp.insert`): the `EXIF` chunk goes
/// before `XMP `, else before `ANIM`, else last, and a `VP8X` header is
/// (re)built with the matching flags. An existing EXIF chunk is edited.
fn webp_with_gps(data: &[u8], gps: &GpsEntries) -> Result<Vec<u8>, GeotagError> {
    let broken = || GeotagError::Format("Not WebP".into());
    if data.len() < 12 || &data[..4] != b"RIFF" || &data[8..12] != b"WEBP" {
        return Err(broken());
    }
    let size = 8 + u32::from_le_bytes(data[4..8].try_into().expect("4")) as usize;
    let size = size.min(data.len());
    let mut chunks: Vec<([u8; 4], Vec<u8>)> = Vec::new();
    let mut p = 12;
    while p + 8 < size {
        let fourcc: [u8; 4] = data[p..p + 4].try_into().expect("4");
        let len = u32::from_le_bytes(data[p + 4..p + 8].try_into().expect("4")) as usize;
        let body = data.get(p + 8..p + 8 + len).ok_or_else(broken)?;
        chunks.push((fourcc, body.to_vec()));
        p += 8 + len + (len % 2);
    }
    let old = chunks.iter().position(|(f, _)| f == b"EXIF");
    let (prefix, old_tiff) = match old.map(|i| chunks[i].1.as_slice()) {
        Some(body) if body.starts_with(EXIF_HEADER) => (EXIF_HEADER, Some(&body[6..])),
        Some(body) => (&b""[..], Some(body)),
        None => (&b""[..], None),
    };
    let mut body = prefix.to_vec();
    body.extend(tiff_with_gps(old_tiff, gps));
    match old {
        Some(i) => chunks[i].1 = body,
        None => {
            let at = chunks
                .iter()
                .position(|(f, _)| f == b"XMP ")
                .or_else(|| chunks.iter().position(|(f, _)| f == b"ANIM"))
                .unwrap_or(chunks.len());
            chunks.insert(at, (*b"EXIF", body));
        }
    }
    let vp8x = vp8x_chunk(&chunks).ok_or_else(broken)?;
    if chunks.first().is_some_and(|(f, _)| f == b"VP8X") {
        chunks.remove(0);
    }
    chunks.insert(0, (*b"VP8X", vp8x));
    let mut out = b"RIFF\0\0\0\0WEBP".to_vec();
    for (fourcc, body) in &chunks {
        out.extend(fourcc);
        out.extend((body.len() as u32).to_le_bytes());
        out.extend(body);
        if body.len() % 2 == 1 {
            out.push(0);
        }
    }
    let riff_len = (out.len() - 8) as u32;
    out[4..8].copy_from_slice(&riff_len.to_le_bytes());
    Ok(out)
}

/// piexif `set_vp8x`: flags from the chunks, canvas size from the last
/// image chunk that states one.
fn vp8x_chunk(chunks: &[([u8; 4], Vec<u8>)]) -> Option<Vec<u8>> {
    let (mut icc, mut alpha, mut exif, mut xmp, mut anim) = (false, false, false, false, false);
    let mut size: Option<(u32, u32)> = None;
    let u24 = |b: &[u8]| u32::from(b[0]) | u32::from(b[1]) << 8 | u32::from(b[2]) << 16;
    for (fourcc, d) in chunks {
        match fourcc {
            b"VP8X" if d.len() >= 10 => {
                size = Some((u24(&d[d.len() - 6..]) + 1, u24(&d[d.len() - 3..]) + 1));
            }
            b"VP8 " => {
                let at = d.windows(3).position(|w| w == [0x9D, 0x01, 0x2A])? + 3;
                let w = u32::from(u16::from_le_bytes(d.get(at..at + 2)?.try_into().ok()?));
                let h = u32::from(u16::from_le_bytes(d.get(at + 2..at + 4)?.try_into().ok()?));
                size = Some((w, h));
            }
            b"VP8L" if d.len() >= 5 => {
                if (d[4] >> 4) & 1 == 1 {
                    alpha = true;
                }
                let w = ((u32::from(d[2]) & 0x3F) << 8 | u32::from(d[1])) + 1;
                let h = ((u32::from(d[4]) & 0x0F) << 10
                    | u32::from(d[3]) << 2
                    | (u32::from(d[2]) & 0xC0) >> 6)
                    + 1;
                size = Some((w, h));
            }
            b"ANMF" if d.len() >= 12 => {
                size = Some((u24(&d[6..9]) + 1, u24(&d[9..12]) + 1));
            }
            b"ICCP" => icc = true,
            b"ALPH" => alpha = true,
            b"EXIF" => exif = true,
            b"XMP " => xmp = true,
            b"ANIM" => anim = true,
            _ => {}
        }
    }
    let (w, h) = size?;
    let flags = u8::from(icc) << 5
        | u8::from(alpha) << 4
        | u8::from(exif) << 3
        | u8::from(xmp) << 2
        | u8::from(anim) << 1;
    let mut out = vec![flags, 0, 0, 0];
    out.extend(&(w - 1).to_le_bytes()[..3]);
    out.extend(&(h - 1).to_le_bytes()[..3]);
    Some(out)
}

/// PNG: the `eXIf` chunk is edited in place, or a new one goes before the
/// first `IDAT`. The pixels and every other chunk stay as they are.
fn png_with_gps(data: &[u8], gps: &GpsEntries) -> Result<Vec<u8>, GeotagError> {
    let broken = || GeotagError::Format("Broken PNG data".into());
    const SIG: &[u8] = b"\x89PNG\r\n\x1a\n";
    if !data.starts_with(SIG) {
        return Err(broken());
    }
    let mut chunks: Vec<(usize, usize, [u8; 4])> = Vec::new(); // start, end, type
    let mut p = SIG.len();
    while p + 12 <= data.len() {
        let len = u32::from_be_bytes(data[p..p + 4].try_into().expect("4")) as usize;
        let kind: [u8; 4] = data[p + 4..p + 8].try_into().expect("4");
        let end = p + 12 + len;
        if end > data.len() {
            return Err(broken());
        }
        chunks.push((p, end, kind));
        p = end;
        if &kind == b"IEND" {
            break;
        }
    }
    let exif = chunks.iter().find(|c| &c.2 == b"eXIf").copied();
    let (insert_at, skip_to, old_tiff) = match exif {
        Some((s, e, _)) => (s, e, Some(&data[s + 8..e - 4])),
        None => {
            let idat = chunks
                .iter()
                .find(|c| &c.2 == b"IDAT")
                .ok_or_else(broken)?
                .0;
            (idat, idat, None)
        }
    };
    let tiff = tiff_with_gps(old_tiff, gps);
    let mut chunk = (tiff.len() as u32).to_be_bytes().to_vec();
    chunk.extend(b"eXIf");
    chunk.extend(&tiff);
    let crc = crc32(&chunk[4..]);
    chunk.extend(crc.to_be_bytes());
    let mut out = data[..insert_at].to_vec();
    out.extend(chunk);
    out.extend(&data[skip_to..]);
    Ok(out)
}

/// CRC-32 (ISO-HDLC, as PNG uses).
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

// ---------------------------------------------------------------------------
// _write_block_reason
// ---------------------------------------------------------------------------

/// Python's `strerror` for an I/O error (`open()` on Windows maps Win32
/// errors to CRT errno values).
fn py_strerror(e: &std::io::Error) -> (i32, String) {
    use std::io::ErrorKind::*;
    match e.kind() {
        PermissionDenied | ReadOnlyFilesystem => (13, "Permission denied".into()),
        NotFound => (2, "No such file or directory".into()),
        IsADirectory => (13, "Permission denied".into()),
        _ => (e.raw_os_error().unwrap_or(0), e.to_string()),
    }
}

/// `repr(str(path))` as Python prints it in an `OSError`.
fn py_repr_path(path: &Path) -> String {
    let s = path.to_string_lossy();
    let quote = if s.contains('\'') && !s.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::from(quote);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

/// `_write_block_reason(path)`: why the location cannot be written for
/// `path` (`None` if it can). Probes the real target without changing it:
/// the sidecar (or its folder) when XMP sidecars are on or the format goes
/// to the sidecar (F103), else the file opened for update.
pub fn write_block_reason(
    path: &Path,
    write_xmp_sidecars: bool,
    ensure_writable: EnsureWritable<'_>,
) -> Option<String> {
    if let Err(message) = ensure_writable(path) {
        return Some(message);
    }
    if write_xmp_sidecars || gps_target(path) == GpsTarget::Sidecar {
        let target = xmp::sidecar_path(path);
        if let Err(message) = ensure_writable(&target) {
            return Some(format!("Cannot write XMP sidecar ({message})."));
        }
        let probe = if target.exists() {
            std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&target)
                .map(drop)
                .map_err(|e| (e, target.clone()))
        } else {
            let dir = target
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| PathBuf::from("."));
            tempfile::tempfile_in(&dir).map(drop).map_err(|e| (e, dir))
        };
        return probe.err().map(|(e, at)| {
            let (errno, text) = py_strerror(&e);
            format!(
                "Cannot write XMP sidecar ([Errno {errno}] {text}: {}).",
                py_repr_path(&at)
            )
        });
    }
    match std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
    {
        Ok(_) => None,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Some("The file no longer exists.".into())
        }
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => Some(format!(
            "The OS denies write access to this file ({}).",
            py_strerror(&e).1
        )),
        Err(e) => Some(format!(
            "The file cannot be opened for writing ({}).",
            py_strerror(&e).1
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use exif::{In, Tag};

    fn writable(_: &Path) -> Result<(), String> {
        Ok(())
    }

    fn read_gps(data: &[u8]) -> (String, String, String, String) {
        let exif = crate::exif::read_image_exif(data).expect("exif");
        let get = |tag| exif_field(&exif, tag);
        (
            get(Tag::GPSLatitudeRef),
            get(Tag::GPSLatitude),
            get(Tag::GPSLongitudeRef),
            get(Tag::GPSLongitude),
        )
    }

    fn exif_field(exif: &crate::exif::ImageExif, tag: Tag) -> String {
        exif.inner()
            .get_field(tag, In::PRIMARY)
            .map(|f| f.display_value().to_string())
            .unwrap_or_default()
    }

    #[test]
    fn dms_like_python() {
        assert_eq!(decimal_to_dms(52.52), [(52, 1), (31, 1), (1200, 100)]);
        assert_eq!(decimal_to_dms(-13.405), [(13, 1), (24, 1), (1800, 100)]);
        // round() is half-to-even
        assert_eq!(decimal_to_dms(0.000_006_25)[2], (2, 100));
    }

    #[test]
    fn jpeg_keeps_existing_exif_and_app0() {
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::new(16, 8));
        let mut jpeg = Vec::new();
        img.write_to(
            &mut std::io::Cursor::new(&mut jpeg),
            image::ImageFormat::Jpeg,
        )
        .unwrap();
        assert_eq!(&jpeg[2..4], [0xFF, 0xE0]); // JFIF APP0
        let gps = gps_entries(52.52, -13.405);
        let first = jpeg_with_gps(&jpeg, &gps).unwrap();
        assert_eq!(&first[2..4], [0xFF, 0xE0], "APP0 kept");
        let (lat_ref, lat, lon_ref, lon) = read_gps(&first);
        assert_eq!((lat_ref.as_str(), lon_ref.as_str()), ("N", "W"));
        assert!(lat.starts_with("52 deg 31 min 12"), "{lat}");
        assert!(lon.starts_with("13 deg 24 min 18"), "{lon}");
        // a second write replaces the GPS, keeps one EXIF segment
        let second = jpeg_with_gps(&first, &gps_entries(-1.5, 2.25)).unwrap();
        assert_eq!(read_gps(&second).0, "S");
        let exif_segments = second
            .windows(10)
            .filter(|w| w[..2] == [0xFF, 0xE1] && &w[4..] == EXIF_HEADER)
            .count();
        assert_eq!(exif_segments, 1);
        let decoded = image::load_from_memory(&second).unwrap();
        assert_eq!(decoded.width(), 16);
    }

    #[test]
    fn png_and_webp_stay_decodable() {
        let img = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            5,
            3,
            image::Rgba([1, 2, 3, 4]),
        ));
        for format in [image::ImageFormat::Png, image::ImageFormat::WebP] {
            let mut data = Vec::new();
            img.write_to(&mut std::io::Cursor::new(&mut data), format)
                .unwrap();
            let gps = gps_entries(10.5, 20.25);
            let out = if format == image::ImageFormat::Png {
                png_with_gps(&data, &gps).unwrap()
            } else {
                webp_with_gps(&data, &gps).unwrap()
            };
            let decoded = image::load_from_memory(&out).unwrap();
            assert_eq!(decoded.to_rgba8(), img.to_rgba8(), "{format:?}");
            assert_eq!(read_gps(&out).0, "N", "{format:?}");
        }
    }

    #[test]
    fn other_formats_go_to_the_sidecar() {
        let dir = tempfile::tempdir().unwrap();
        let gif = dir.path().join("anim.gif");
        std::fs::write(&gif, b"GIF89a....").unwrap();
        let before = std::fs::read(&gif).unwrap();
        let target = update_exif_gps(&gif, 2.25, 48.5, &writable).unwrap();
        assert_eq!(target, GpsTarget::Sidecar);
        assert_eq!(std::fs::read(&gif).unwrap(), before);
        let root = xmp::read_tree(&xmp::sidecar_path(&gif)).unwrap();
        assert_eq!(xmp::values(&root, "exif:GPSLatitude"), ["48.5"]);
        assert_eq!(write_block_reason(&gif, false, &writable), None);
        let missing = dir.path().join("gone.jpg");
        assert_eq!(
            write_block_reason(&missing, false, &writable).as_deref(),
            Some("The file no longer exists.")
        );
        let refused = |_: &Path| Err("Media directory 'x' is read-only.".to_owned());
        assert_eq!(
            write_block_reason(&gif, false, &refused).as_deref(),
            Some("Media directory 'x' is read-only.")
        );
    }
}
