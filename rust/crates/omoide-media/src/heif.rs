//! HEIF/HEIC decoding through libheif, loaded at runtime (PLAN.md §14,
//! P3-2): what pillow-heif does for `Image.open` on a HEIF file.
//!
//! pillow-heif decodes the primary image with libheif's default decoding
//! options plus `convert_hdr_to_8bit`, into interleaved RGB (RGBA when the
//! image has alpha), with libheif's transformations (rotation, mirroring,
//! crop) applied; it then resets the EXIF orientation to 1, so Pillow's
//! `exif_transpose` does nothing for HEIF.
//!
//! The library: `OMOIDE_LIBHEIF_PATH`, else the platform name
//! (`libheif.dll` / `libheif.so.1` / `libheif.1.dylib`). On Windows the
//! dependencies are looked up next to the DLL, so pillow-heif's bundled
//! `libheif-*.dll` (with its libde265/x265) works as is.

// FFI to a runtime-loaded C library: every call is unsafe by nature; the
// unsafe code stays in this module.
#![allow(unsafe_code)]

use std::ffi::{CStr, c_char, c_int, c_uint, c_void};
use std::path::PathBuf;
use std::sync::OnceLock;

use image::{DynamicImage, RgbImage, RgbaImage};

/// `ftyp` brands pillow-heif accepts (`_is_supported_heif`).
const BRANDS: [&[u8; 4]; 10] = [
    b"heic", b"heix", b"heim", b"heis", b"hevc", b"hevx", b"hevm", b"hevs", b"mif1", b"msf1",
];

/// pillow-heif's `_is_supported_heif`: `ftyp` at offset 4 with a HEIF brand.
pub fn is_heif(data: &[u8]) -> bool {
    data.len() >= 12 && &data[4..8] == b"ftyp" && BRANDS.iter().any(|b| &data[8..12] == *b)
}

#[repr(C)]
#[derive(Clone, Copy)]
struct HeifError {
    code: c_uint,
    subcode: c_uint,
    message: *const c_char,
}

/// The fields of `heif_decoding_options` up to `convert_hdr_to_8bit`
/// (version ≥ 2); the struct is allocated by libheif and longer.
#[repr(C)]
struct DecodingOptionsPrefix {
    version: u8,
    ignore_transformations: u8,
    start_progress: *const c_void,
    on_progress: *const c_void,
    end_progress: *const c_void,
    progress_user_data: *mut c_void,
    convert_hdr_to_8bit: u8,
}

const COLORSPACE_RGB: c_uint = 1;
const CHROMA_INTERLEAVED_RGB: c_uint = 10;
const CHROMA_INTERLEAVED_RGBA: c_uint = 11;
const CHANNEL_INTERLEAVED: c_uint = 10;

type Ctx = c_void;
type Handle = c_void;
type Image = c_void;

struct Api {
    _lib: libloading::Library,
    version: String,
    context_alloc: unsafe extern "C" fn() -> *mut Ctx,
    context_free: unsafe extern "C" fn(*mut Ctx),
    read_from_memory:
        unsafe extern "C" fn(*mut Ctx, *const c_void, usize, *const c_void) -> HeifError,
    primary_handle: unsafe extern "C" fn(*mut Ctx, *mut *mut Handle) -> HeifError,
    has_alpha: unsafe extern "C" fn(*const Handle) -> c_int,
    handle_release: unsafe extern "C" fn(*const Handle),
    options_alloc: unsafe extern "C" fn() -> *mut DecodingOptionsPrefix,
    options_free: unsafe extern "C" fn(*mut DecodingOptionsPrefix),
    decode: unsafe extern "C" fn(
        *const Handle,
        *mut *mut Image,
        c_uint,
        c_uint,
        *const DecodingOptionsPrefix,
    ) -> HeifError,
    width: unsafe extern "C" fn(*const Image, c_uint) -> c_int,
    height: unsafe extern "C" fn(*const Image, c_uint) -> c_int,
    plane: unsafe extern "C" fn(*const Image, c_uint, *mut c_int) -> *const u8,
    image_release: unsafe extern "C" fn(*const Image),
}

// The function pointers are plain C entry points into a library that stays
// loaded for the process; libheif is thread-safe per context.
unsafe impl Send for Api {}
unsafe impl Sync for Api {}

fn library_path() -> PathBuf {
    if let Some(path) = std::env::var_os("OMOIDE_LIBHEIF_PATH").filter(|p| !p.is_empty()) {
        return PathBuf::from(path);
    }
    let name = if cfg!(windows) {
        "libheif.dll"
    } else if cfg!(target_os = "macos") {
        "libheif.1.dylib"
    } else {
        "libheif.so.1"
    };
    // Native packages need an absolute path (Windows' altered search order),
    // independent of the shortcut's working directory. Other installs keep
    // loading the system library as before.
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let candidates = [
            dir.join(name),
            dir.join("../Resources").join(name),
            dir.join("../Frameworks").join(name),
            dir.join("../lib").join(exe.file_name().unwrap()).join(name),
        ];
        if let Some(path) = candidates.into_iter().find(|p| p.is_file()) {
            return path;
        }
    }
    PathBuf::from(name)
}

fn open_library(path: &std::path::Path) -> Result<libloading::Library, libloading::Error> {
    #[cfg(windows)]
    {
        use libloading::os::windows::{LOAD_WITH_ALTERED_SEARCH_PATH, Library};
        // The altered search order (dependencies next to the DLL) needs a
        // path with backslashes.
        let path = PathBuf::from(path.to_string_lossy().replace('/', "\\"));
        // SAFETY: loading libheif runs its initializers only.
        unsafe { Library::load_with_flags(path, LOAD_WITH_ALTERED_SEARCH_PATH).map(Into::into) }
    }
    #[cfg(not(windows))]
    {
        // SAFETY: loading libheif runs its initializers only.
        unsafe { libloading::Library::new(path) }
    }
}

fn load() -> Result<Api, String> {
    let path = library_path();
    let lib = open_library(&path).map_err(|e| format!("cannot load {}: {e}", path.display()))?;
    // SAFETY: the symbol types match libheif's C API (heif.h, ≥ 1.17).
    unsafe {
        macro_rules! sym {
            ($name:literal) => {
                *lib.get(concat!($name, "\0").as_bytes())
                    .map_err(|e| format!("{}: {e}", $name))?
            };
        }
        let init: unsafe extern "C" fn(*mut c_void) -> HeifError = sym!("heif_init");
        let get_version: unsafe extern "C" fn() -> *const c_char = sym!("heif_get_version");
        let err = init(std::ptr::null_mut());
        if err.code != 0 {
            return Err(format!("heif_init: {}", message(&err)));
        }
        let version = CStr::from_ptr(get_version()).to_string_lossy().into_owned();
        Ok(Api {
            version,
            context_alloc: sym!("heif_context_alloc"),
            context_free: sym!("heif_context_free"),
            read_from_memory: sym!("heif_context_read_from_memory_without_copy"),
            primary_handle: sym!("heif_context_get_primary_image_handle"),
            has_alpha: sym!("heif_image_handle_has_alpha_channel"),
            handle_release: sym!("heif_image_handle_release"),
            options_alloc: sym!("heif_decoding_options_alloc"),
            options_free: sym!("heif_decoding_options_free"),
            decode: sym!("heif_decode_image"),
            width: sym!("heif_image_get_width"),
            height: sym!("heif_image_get_height"),
            plane: sym!("heif_image_get_plane_readonly"),
            image_release: sym!("heif_image_release"),
            _lib: lib,
        })
    }
}

fn api() -> Result<&'static Api, String> {
    static API: OnceLock<Result<Api, String>> = OnceLock::new();
    API.get_or_init(load).as_ref().map_err(Clone::clone)
}

fn message(err: &HeifError) -> String {
    if err.message.is_null() {
        format!("libheif error {}/{}", err.code, err.subcode)
    } else {
        // SAFETY: libheif's messages are NUL-terminated static or object-owned strings.
        unsafe { CStr::from_ptr(err.message) }
            .to_string_lossy()
            .into_owned()
    }
}

/// The loaded libheif version, or why it isn't available.
pub fn libheif_version() -> Result<String, String> {
    api().map(|a| a.version.clone())
}

/// Frees the libheif objects in reverse order of creation.
struct Guard<'a> {
    api: &'a Api,
    ctx: *mut Ctx,
    handle: *mut Handle,
    image: *mut Image,
    options: *mut DecodingOptionsPrefix,
}

impl Drop for Guard<'_> {
    fn drop(&mut self) {
        // SAFETY: each pointer is null or was returned by libheif and not freed.
        unsafe {
            if !self.image.is_null() {
                (self.api.image_release)(self.image);
            }
            if !self.options.is_null() {
                (self.api.options_free)(self.options);
            }
            if !self.handle.is_null() {
                (self.api.handle_release)(self.handle);
            }
            if !self.ctx.is_null() {
                (self.api.context_free)(self.ctx);
            }
        }
    }
}

/// Decodes the primary image of a HEIF file to RGB or RGBA (8-bit).
pub fn decode_heif(data: &[u8]) -> Result<DynamicImage, String> {
    let api = api()?;
    let mut g = Guard {
        api,
        ctx: std::ptr::null_mut(),
        handle: std::ptr::null_mut(),
        image: std::ptr::null_mut(),
        options: std::ptr::null_mut(),
    };
    // SAFETY: libheif C API; `data` outlives the context (freed by `g`).
    unsafe {
        g.ctx = (api.context_alloc)();
        if g.ctx.is_null() {
            return Err("heif_context_alloc failed".into());
        }
        let err = (api.read_from_memory)(g.ctx, data.as_ptr().cast(), data.len(), std::ptr::null());
        if err.code != 0 {
            return Err(message(&err));
        }
        let err = (api.primary_handle)(g.ctx, &mut g.handle);
        if err.code != 0 {
            return Err(message(&err));
        }
        let alpha = (api.has_alpha)(g.handle) != 0;
        g.options = (api.options_alloc)();
        if g.options.is_null() {
            return Err("heif_decoding_options_alloc failed".into());
        }
        if (*g.options).version >= 2 {
            (*g.options).convert_hdr_to_8bit = 1;
        }
        let chroma = if alpha {
            CHROMA_INTERLEAVED_RGBA
        } else {
            CHROMA_INTERLEAVED_RGB
        };
        let err = (api.decode)(g.handle, &mut g.image, COLORSPACE_RGB, chroma, g.options);
        if err.code != 0 {
            return Err(message(&err));
        }
        let w = (api.width)(g.image, CHANNEL_INTERLEAVED);
        let h = (api.height)(g.image, CHANNEL_INTERLEAVED);
        let mut stride: c_int = 0;
        let plane = (api.plane)(g.image, CHANNEL_INTERLEAVED, &mut stride);
        if plane.is_null() || w <= 0 || h <= 0 || stride <= 0 {
            return Err("libheif returned no image plane".into());
        }
        let (w, h, stride) = (w as usize, h as usize, stride as usize);
        let channels = if alpha { 4 } else { 3 };
        let mut pixels = Vec::with_capacity(w * h * channels);
        for y in 0..h {
            let row = std::slice::from_raw_parts(plane.add(y * stride), w * channels);
            pixels.extend_from_slice(row);
        }
        let (w, h) = (w as u32, h as u32);
        Ok(if alpha {
            DynamicImage::ImageRgba8(RgbaImage::from_raw(w, h, pixels).expect("plane size"))
        } else {
            DynamicImage::ImageRgb8(RgbImage::from_raw(w, h, pixels).expect("plane size"))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brands() {
        let mut data = *b"\0\0\0\x18ftypheic\0\0\0\0";
        assert!(is_heif(&data));
        data[8..12].copy_from_slice(b"avif");
        assert!(!is_heif(&data));
        assert!(!is_heif(b"short"));
    }
}
