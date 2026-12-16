//! Whether this PC can run the TensorRT provider (Windows desktop app, F372).
//!
//! TensorRT comes from the user, so it can be missing, incomplete or not fit
//! the GPU or driver. Asking first keeps such PCs on DirectML without a failed
//! attempt per model, and the log names the reason. What this can't see, such
//! as a damaged library, fails when the session is created, which falls back
//! to DirectML too (`session::create_session_with`).
#![allow(unsafe_code)]

use std::ffi::c_int;
use std::path::{Path, PathBuf};

use libloading::os::windows::{LOAD_LIBRARY_SEARCH_SYSTEM32, Library, Symbol};

/// Libraries `onnxruntime_providers_tensorrt.dll` imports.
const TENSORRT_DLLS: [&str; 5] = [
    "nvinfer_10.dll",
    "nvonnxparser_10.dll",
    "cudart64_13.dll",
    "cublas64_13.dll",
    "cudnn64_9.dll",
];

/// CUDA 13's minimum driver (R580) as `cuDriverGetVersion` reports it.
const MIN_DRIVER: c_int = 13_000;
/// CUDA 13's oldest GPU generation: Turing (GTX 16, RTX 20).
const MIN_CAPABILITY: (c_int, c_int) = (7, 5);

/// `Err` says why TensorRT can't be used.
pub fn check_tensorrt() -> Result<(), String> {
    let missing = missing(&TENSORRT_DLLS, &library_dirs());
    if !missing.is_empty() {
        return Err(format!("not on PATH: {}", missing.join(", ")));
    }
    let (driver, capability) = query_gpu()?;
    check_gpu(driver, capability)
}

fn check_gpu(driver: c_int, capability: (c_int, c_int)) -> Result<(), String> {
    if driver < MIN_DRIVER {
        return Err(format!(
            "the NVIDIA driver supports CUDA {}.{}, 13.0 (driver R580) is needed",
            driver / 1000,
            driver % 1000 / 10
        ));
    }
    if capability < MIN_CAPABILITY {
        return Err("the GPU is older than GTX 16 / RTX 20".to_owned());
    }
    Ok(())
}

/// The libraries in `names` that none of `dirs` holds.
fn missing<'a>(names: &[&'a str], dirs: &[PathBuf]) -> Vec<&'a str> {
    names
        .iter()
        .copied()
        .filter(|name| !dirs.iter().any(|dir| dir.join(name).is_file()))
        .collect()
}

/// The directories Windows searches for a provider's libraries: the
/// executable's own and `PATH`.
fn library_dirs() -> Vec<PathBuf> {
    let exe = std::env::current_exe().ok();
    let mut dirs: Vec<PathBuf> = exe
        .iter()
        .filter_map(|exe| exe.parent().map(Path::to_path_buf))
        .collect();
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path).filter(|dir| dir.is_absolute()));
    }
    dirs
}

/// CUDA version of the driver and compute capability of the first GPU, which
/// is the one ONNX Runtime uses.
fn query_gpu() -> Result<(c_int, (c_int, c_int)), String> {
    const CAPABILITY_MAJOR: c_int = 75;
    const CAPABILITY_MINOR: c_int = 76;
    type Get = unsafe extern "system" fn(*mut c_int) -> c_int;

    // SAFETY: the driver's own library, from System32 only.
    let driver = unsafe { Library::load_with_flags("nvcuda.dll", LOAD_LIBRARY_SEARCH_SYSTEM32) }
        .map_err(|_| "no NVIDIA driver".to_owned())?;
    let ok = |code: c_int| match code {
        0 => Ok(()),
        100 => Err("no usable NVIDIA GPU".to_owned()),
        code => Err(format!("the NVIDIA driver reports CUDA error {code}")),
    };
    let lost = |err: libloading::Error| format!("unexpected NVIDIA driver: {err}");
    let (mut version, mut count, mut device) = (0, 0, 0);
    let (mut major, mut minor) = (0, 0);
    // SAFETY: signatures from cuda.h (`CUDAAPI` is stdcall); every pointer is a
    // live c_int, and cuInit runs before the device calls.
    let result = unsafe {
        (|| {
            let init: Symbol<unsafe extern "system" fn(u32) -> c_int> =
                driver.get(b"cuInit\0").map_err(lost)?;
            let get_version: Symbol<Get> = driver.get(b"cuDriverGetVersion\0").map_err(lost)?;
            let get_count: Symbol<Get> = driver.get(b"cuDeviceGetCount\0").map_err(lost)?;
            let get_device: Symbol<unsafe extern "system" fn(*mut c_int, c_int) -> c_int> =
                driver.get(b"cuDeviceGet\0").map_err(lost)?;
            let get_attribute: Symbol<
                unsafe extern "system" fn(*mut c_int, c_int, c_int) -> c_int,
            > = driver.get(b"cuDeviceGetAttribute\0").map_err(lost)?;
            ok(init(0))?;
            ok(get_version(&mut version))?;
            ok(get_count(&mut count))?;
            if count == 0 {
                return ok(100);
            }
            ok(get_device(&mut device, 0))?;
            ok(get_attribute(&mut major, CAPABILITY_MAJOR, device))?;
            ok(get_attribute(&mut minor, CAPABILITY_MINOR, device))
        })()
    };
    // Initialized drivers stay loaded; ONNX Runtime uses the same one.
    std::mem::forget(driver);
    result.map(|()| (version, (major, minor)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn libraries_may_be_spread_over_directories() {
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let dirs = [a.path().to_path_buf(), b.path().to_path_buf()];
        for (i, name) in TENSORRT_DLLS.iter().enumerate() {
            assert_eq!(missing(&TENSORRT_DLLS, &dirs), TENSORRT_DLLS[i..], "{name}");
            std::fs::write(dirs[i % 2].join(name), b"").unwrap();
        }
        assert!(missing(&TENSORRT_DLLS, &dirs).is_empty());
    }

    #[test]
    fn old_drivers_and_gpus_are_refused() {
        assert_eq!(check_gpu(13_030, (8, 6)), Ok(()));
        assert_eq!(check_gpu(13_000, (7, 5)), Ok(()));
        assert!(check_gpu(12_080, (8, 6)).unwrap_err().contains("CUDA 12.8"));
        assert!(check_gpu(13_000, (7, 0)).is_err());
        assert!(check_gpu(13_000, (6, 1)).is_err());
    }
}
