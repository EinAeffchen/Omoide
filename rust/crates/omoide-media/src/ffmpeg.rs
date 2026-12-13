//! Finding (and on Windows/macOS downloading) ffmpeg: a port of
//! `app/ffmpeg.py` (`ensure_ffmpeg_available`).
//!
//! Python prepends the found ffmpeg directory to `PATH` and sets
//! `FFMPEG_PATH` (setdefault) so later lookups and the bare `ffprobe` call
//! find it. Rust doesn't touch the process environment (`set_var` is unsafe
//! in edition 2024); the same directories are kept here and searched first
//! by [`which`] and [`ffprobe_binary`] (PLAN.md §16 F78).

use std::env;
use std::ffi::OsString;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// One downloadable ffmpeg build (`FFMPEG_RELEASES`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Release {
    pub url: &'static str,
    pub archive_name: &'static str,
    pub binary_name: &'static str,
}

const WINDOWS: Release = Release {
    url: "https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip",
    archive_name: "ffmpeg-release-essentials.zip",
    binary_name: "ffmpeg.exe",
};
/// GPU-oriented Windows build (GPL), only when explicitly requested.
const WINDOWS_GPU: Release = Release {
    url: "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-gpl-shared.zip",
    archive_name: "ffmpeg-gpu.zip",
    binary_name: "ffmpeg.exe",
};
const LINUX_GPU_X86_64: Release = Release {
    url: "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-linux64-gpl.tar.xz",
    archive_name: "ffmpeg-gpu-linux.tar.xz",
    binary_name: "ffmpeg",
};
const LINUX_GPU_ARM64: Release = Release {
    url: "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-linuxarm64-gpl.tar.xz",
    archive_name: "ffmpeg-gpu-linuxarm64.tar.xz",
    binary_name: "ffmpeg",
};
const DARWIN: Release = Release {
    url: "https://evermeet.cx/ffmpeg/ffmpeg-6.1.zip",
    archive_name: "ffmpeg-macos.zip",
    binary_name: "ffmpeg",
};

/// `_is_truthy`.
fn is_truthy(value: Option<&str>) -> bool {
    value.is_some_and(|v| {
        matches!(
            v.trim().to_lowercase().as_str(),
            "1" | "true" | "yes" | "on" | "gpu"
        )
    })
}

/// Python's `GPU_BUILD` marker file: the Rust GPU image says so with
/// `OMOIDE_BUILD_FLAVOR=gpu` (PLAN.md §11.2).
fn gpu_build_marker() -> bool {
    env::var("OMOIDE_BUILD_FLAVOR").is_ok_and(|v| v.trim().eq_ignore_ascii_case("gpu"))
}

fn wants_gpu_build() -> bool {
    let variant = env::var("OMOIDE_FFMPEG_VARIANT")
        .unwrap_or_default()
        .trim()
        .to_lowercase();
    matches!(variant.as_str(), "gpu" | "full" | "btbn" | "gpl")
        || is_truthy(env::var("OMOIDE_GPU_BUILD").ok().as_deref())
        || gpu_build_marker()
}

/// `platform.system().lower()`.
pub fn current_platform() -> &'static str {
    match env::consts::OS {
        "macos" => "darwin",
        other => other,
    }
}

/// `_select_release(current_platform)`: the build to download, if any
/// (plain Linux has none: it's expected to come from the package manager).
pub fn select_release(platform: &str) -> Option<Release> {
    select_release_for(platform, env::consts::ARCH, wants_gpu_build())
}

fn select_release_for(platform: &str, machine: &str, gpu: bool) -> Option<Release> {
    match platform {
        "windows" if gpu => Some(WINDOWS_GPU),
        "windows" => Some(WINDOWS),
        "linux" if gpu => match machine.to_lowercase().as_str() {
            "arm64" | "aarch64" => Some(LINUX_GPU_ARM64),
            "x86_64" | "amd64" => Some(LINUX_GPU_X86_64),
            _ => None,
        },
        "darwin" => Some(DARWIN),
        _ => None,
    }
}

/// Directories Python would have prepended to `PATH`, newest first.
fn injected_dirs() -> &'static Mutex<Vec<PathBuf>> {
    static DIRS: OnceLock<Mutex<Vec<PathBuf>>> = OnceLock::new();
    DIRS.get_or_init(|| Mutex::new(Vec::new()))
}

/// The first injected directory: Python's `os.environ.setdefault("FFMPEG_PATH", …)`.
static FFMPEG_PATH_DEFAULT: OnceLock<PathBuf> = OnceLock::new();

/// `_inject_into_path(bin_dir)`.
fn inject_into_path(bin_dir: &Path) {
    let mut dirs = injected_dirs().lock().unwrap_or_else(|e| e.into_inner());
    dirs.retain(|dir| dir != bin_dir);
    dirs.insert(0, bin_dir.to_path_buf());
    if env::var_os("FFMPEG_PATH").is_none() {
        let _ = FFMPEG_PATH_DEFAULT.set(bin_dir.to_path_buf());
    }
}

/// `FFMPEG_PATH` as Python would see it after the injections.
fn ffmpeg_path_env() -> Option<OsString> {
    match env::var_os("FFMPEG_PATH") {
        Some(v) if !v.is_empty() => Some(v),
        Some(_) => None,
        None => FFMPEG_PATH_DEFAULT
            .get()
            .map(|p| p.clone().into_os_string()),
    }
}

/// Search the provisioned directories and explicit `PATH` entries.
pub fn which(cmd: &str) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = injected_dirs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if let Some(path) = env::var_os("PATH") {
        dirs.extend(env::split_paths(&path).filter(|dir| !dir.as_os_str().is_empty()));
    }
    find_on_path(cmd, &dirs)
}

fn find_on_path(cmd: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    let names = candidate_names(cmd);
    dirs.iter()
        .flat_map(|dir| names.iter().map(move |n| dir.join(n)))
        .find(|p| is_executable(p))
        .and_then(|p| std::path::absolute(p).ok())
}

fn candidate_names(cmd: &str) -> Vec<String> {
    if !cfg!(windows) {
        return vec![cmd.to_owned()];
    }
    let pathext =
        env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD;.VBS;.JS;.WS;.MSC".to_owned());
    let exts: Vec<&str> = pathext.split(';').filter(|e| !e.is_empty()).collect();
    let lower = cmd.to_lowercase();
    if exts.iter().any(|e| lower.ends_with(&e.to_lowercase())) {
        vec![cmd.to_owned()]
    } else {
        exts.iter().map(|e| format!("{cmd}{e}")).collect()
    }
}

fn is_executable(path: &Path) -> bool {
    let Ok(meta) = path.metadata() else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    true
}

/// `_find_existing_ffmpeg(custom_path)`: `general.ffmpeg_path`, then
/// `FFMPEG_PATH` (each a file or a directory holding `ffmpeg`/`ffmpeg.exe`),
/// then `PATH`.
pub fn find_existing_ffmpeg(custom_path: Option<&Path>) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(custom) = custom_path {
        candidates.push(custom.to_path_buf());
    }
    if let Some(env_path) = ffmpeg_path_env() {
        candidates.push(PathBuf::from(env_path));
    }
    for candidate in candidates {
        if !candidate.exists() {
            continue;
        }
        let executable = if candidate.is_file() {
            candidate.clone()
        } else {
            candidate.join("ffmpeg")
        };
        if executable.exists() {
            return std::path::absolute(executable).ok();
        }
        let exe = candidate.join("ffmpeg.exe");
        if exe.exists() {
            return std::path::absolute(exe).ok();
        }
    }
    env::current_exe()
        .ok()
        .and_then(|exe| find_on_path("ffmpeg", &[exe.parent()?.to_path_buf()]))
        .or_else(|| which("ffmpeg"))
}

/// `_locate_binary(root)`: the first `ffmpeg.exe`, else `ffmpeg`, anywhere
/// below `root` (Python's `rglob` also matches directories, e.g. a
/// `share/doc/ffmpeg` folder; Rust only takes files, F78).
pub fn locate_binary(root: &Path) -> Option<PathBuf> {
    ["ffmpeg.exe", "ffmpeg"]
        .iter()
        .find_map(|name| find_file(root, name))
}

fn find_file(dir: &Path, name: &str) -> Option<PathBuf> {
    let mut entries: Vec<_> = std::fs::read_dir(dir).ok()?.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    let mut subdirs = Vec::new();
    for entry in entries {
        let path = entry.path();
        let Ok(ty) = entry.file_type() else { continue };
        if ty.is_dir() {
            subdirs.push(path);
        } else if entry.file_name() == name {
            return Some(path);
        }
    }
    subdirs.iter().find_map(|d| find_file(d, name))
}

/// `_make_executable`: adds the owner's execute bit (zip doesn't keep it).
fn make_executable(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = path.metadata() {
            let mut perms = meta.permissions();
            perms.set_mode(perms.mode() | 0o100);
            let _ = std::fs::set_permissions(path, perms);
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// `_download_and_extract(url, archive_name, target_dir)`.
fn download_and_extract(release: &Release, target_dir: &Path) -> Option<PathBuf> {
    if let Err(err) = std::fs::create_dir_all(target_dir) {
        tracing::warn!("Cannot create {}: {err}", target_dir.display());
        return None;
    }
    tracing::info!("Downloading ffmpeg from {}", release.url);
    let data = match download(release.url) {
        Ok(data) => data,
        Err(err) => {
            tracing::warn!("Failed to download ffmpeg: {err}");
            return None;
        }
    };
    if let Err(err) = extract(release.archive_name, &data, target_dir) {
        tracing::warn!("Downloaded ffmpeg archive is invalid: {err}");
        return None;
    }
    locate_binary(target_dir)
}

fn download(url: &str) -> Result<Vec<u8>, String> {
    let response = reqwest::blocking::get(url).map_err(|e| e.to_string())?;
    let response = response.error_for_status().map_err(|e| e.to_string())?;
    Ok(response.bytes().map_err(|e| e.to_string())?.to_vec())
}

/// Unpacks a `.tar.xz` (the BtbN Linux builds) or a zip archive.
fn extract(archive_name: &str, data: &[u8], target_dir: &Path) -> Result<(), String> {
    if [".tar.xz", ".txz"]
        .iter()
        .any(|s| archive_name.ends_with(s))
    {
        let xz = lzma_rust2::XzReader::new(Cursor::new(data), true);
        tar::Archive::new(xz)
            .unpack(target_dir)
            .map_err(|e| e.to_string())
    } else {
        let mut zip = zip::ZipArchive::new(Cursor::new(data)).map_err(|e| e.to_string())?;
        zip.extract(target_dir).map_err(|e| e.to_string())
    }
}

/// `ensure_ffmpeg_available()`: the ffmpeg binary to run, downloading a
/// build into `<data_dir>/tools/ffmpeg` where there is one for this
/// platform. `custom_path` is `general.ffmpeg_path`.
pub fn ensure_ffmpeg_available(custom_path: Option<&Path>, data_dir: &Path) -> Option<PathBuf> {
    if let Some(existing) = find_existing_ffmpeg(custom_path) {
        if let Some(dir) = existing.parent() {
            inject_into_path(dir);
        }
        tracing::debug!("Found existing ffmpeg at {}", existing.display());
        return Some(existing);
    }
    let Some(release) = select_release(current_platform()) else {
        tracing::warn!(
            "ffmpeg not found on PATH. Please install ffmpeg manually and set OMOIDE_GENERAL__ffmpeg_path."
        );
        return None;
    };
    let install_dir = data_dir.join("tools").join("ffmpeg");
    if let Err(err) = std::fs::create_dir_all(&install_dir) {
        tracing::warn!("Cannot create {}: {err}", install_dir.display());
        return None;
    }
    let binary =
        locate_binary(&install_dir).or_else(|| download_and_extract(&release, &install_dir));
    let Some(binary) = binary.filter(|b| b.exists()) else {
        tracing::warn!("Unable to provision ffmpeg automatically. Please install it manually.");
        return None;
    };
    make_executable(&binary);
    if let Some(dir) = binary.parent() {
        inject_into_path(dir);
    }
    tracing::info!("ffmpeg available at {}", binary.display());
    Some(binary)
}

/// The companion next to a selected ffmpeg, or the one on `PATH`.
pub fn ffprobe_binary() -> Option<PathBuf> {
    which("ffprobe")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truthy_matches_python() {
        for v in ["1", "true", " Yes ", "ON", "gpu"] {
            assert!(is_truthy(Some(v)), "{v}");
        }
        for v in ["0", "", "no", "cuda"] {
            assert!(!is_truthy(Some(v)), "{v}");
        }
        assert!(!is_truthy(None));
    }

    #[test]
    fn release_selection() {
        assert_eq!(select_release_for("windows", "amd64", false), Some(WINDOWS));
        assert_eq!(
            select_release_for("windows", "amd64", true),
            Some(WINDOWS_GPU)
        );
        assert_eq!(select_release_for("linux", "x86_64", false), None);
        assert_eq!(
            select_release_for("linux", "x86_64", true),
            Some(LINUX_GPU_X86_64)
        );
        assert_eq!(
            select_release_for("linux", "aarch64", true),
            Some(LINUX_GPU_ARM64)
        );
        assert_eq!(select_release_for("linux", "riscv64", true), None);
        assert_eq!(select_release_for("darwin", "arm64", true), Some(DARWIN));
        assert_eq!(select_release_for("freebsd", "x86_64", false), None);
    }

    #[test]
    fn custom_path_file_or_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let name = if cfg!(windows) {
            "ffmpeg.exe"
        } else {
            "ffmpeg"
        };
        let bin = tmp.path().join(name);
        std::fs::write(&bin, b"").unwrap();
        assert_eq!(find_existing_ffmpeg(Some(&bin)), Some(bin.clone()));
        assert_eq!(find_existing_ffmpeg(Some(tmp.path())), Some(bin));
    }

    #[cfg(windows)]
    #[test]
    fn packaged_pair_precedes_path_entries() {
        let temp = tempfile::tempdir().unwrap();
        let unrelated = temp.path().join("cwd");
        let packaged = temp.path().join("packaged");
        let system = temp.path().join("system");
        for directory in [&unrelated, &packaged, &system] {
            std::fs::create_dir(directory).unwrap();
            for name in ["ffmpeg.exe", "ffprobe.exe"] {
                std::fs::write(directory.join(name), b"fixture").unwrap();
            }
        }
        for name in ["ffmpeg", "ffprobe"] {
            let binary = format!("{name}.EXE");
            let selected = find_on_path(name, &[packaged.clone(), system.clone()]).unwrap();
            assert_eq!(selected.parent(), Some(packaged.as_path()));
            assert_eq!(selected.file_name(), Some(binary.as_ref()));
            assert_eq!(
                find_on_path(name, std::slice::from_ref(&system))
                    .unwrap()
                    .parent(),
                Some(system.as_path())
            );
        }
    }

    #[test]
    fn locate_binary_prefers_exe_and_skips_directories() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("a/share/doc/ffmpeg")).unwrap();
        std::fs::create_dir_all(root.join("b/bin")).unwrap();
        std::fs::write(root.join("b/bin/ffmpeg"), b"").unwrap();
        assert_eq!(locate_binary(root), Some(root.join("b/bin/ffmpeg")));
        std::fs::write(root.join("b/bin/ffmpeg.exe"), b"").unwrap();
        assert_eq!(locate_binary(root), Some(root.join("b/bin/ffmpeg.exe")));
    }

    #[test]
    fn extracts_zip_and_tar_xz() {
        use std::io::Write;
        let tmp = tempfile::tempdir().unwrap();
        // zip
        let mut buf = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut buf);
            zip.start_file(
                "ffmpeg-7/bin/ffmpeg.exe",
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
            zip.write_all(b"exe").unwrap();
            zip.finish().unwrap();
        }
        let zdir = tmp.path().join("z");
        extract("x.zip", buf.get_ref(), &zdir).unwrap();
        assert_eq!(
            locate_binary(&zdir),
            Some(zdir.join("ffmpeg-7/bin/ffmpeg.exe"))
        );
        // tar.xz
        let mut tar = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_size(3);
        header.set_mode(0o755);
        header.set_cksum();
        tar.append_data(&mut header, "ffmpeg-master/bin/ffmpeg", &b"elf"[..])
            .unwrap();
        let tar = tar.into_inner().unwrap();
        let mut xz =
            lzma_rust2::XzWriter::new(Vec::new(), lzma_rust2::XzOptions::default()).unwrap();
        xz.write_all(&tar).unwrap();
        let xz = xz.finish().unwrap();
        let tdir = tmp.path().join("t");
        extract("x.tar.xz", &xz, &tdir).unwrap();
        assert_eq!(
            locate_binary(&tdir),
            Some(tdir.join("ffmpeg-master/bin/ffmpeg"))
        );
        assert!(extract("x.zip", b"not a zip", &tdir).is_err());
    }
}
