//! Release web bundle and staged desktop app (formerly build_web.py and the
//! local part of build_desktop.py). Every desktop build creates a fresh folder
//! in out/desktop/. Installers stay with build_desktop.py `--formats`.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

use crate::fetch::sha256_file;
use crate::{Paths, describe, native_dirs, run, search_path, sub, which};

/// P5-12 size gate for the compressed release WASM.
const BROTLI_LIMIT: u64 = 3_000_000;

pub struct Options {
    pub dev: bool,
    pub skip_web: bool,
    pub offline: bool,
}

fn release_public(paths: &Paths) -> PathBuf {
    sub(&paths.rust, "target/dx/omoide-web/release/web/public")
}

/// Clean, size-checked CSR release bundle plus its `size.json` report.
pub fn build_web_release(paths: &Paths, offline: bool) -> Result<()> {
    let public = release_public(paths);
    ensure!(
        !public.is_symlink(),
        "{} must not be a symlink",
        public.display()
    );
    let dx = env::var_os("DX")
        .map(PathBuf::from)
        .or_else(|| which(paths, "dx"));
    let Some(dx) = dx else {
        bail!("Install the pinned Dioxus CLI (`cargo xtask fetch`) or set DX to its executable.")
    };
    ensure!(
        which(paths, "wasm-opt").is_some(),
        "wasm-opt must be available on PATH for the release optimizer."
    );
    if public.exists() {
        fs::remove_dir_all(&public)?;
    }
    let mut command = Command::new(dx);
    command.args([
        "build",
        "--package",
        "omoide-web",
        "--platform",
        "web",
        "--release",
        "--profile",
        "web-release",
    ]);
    command.args(["--debug-symbols", "false", "--locked"]);
    if offline {
        command.arg("--offline");
    }
    run(paths, command.current_dir(paths.web()))?;

    let wasm: Vec<PathBuf> = fs::read_dir(public.join("assets"))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "wasm"))
        .collect();
    ensure!(
        wasm.len() == 1,
        "Expected one clean WASM artifact: {wasm:?}"
    );
    let wasm = &wasm[0];
    let compressed = wasm.with_extension("wasm.br");
    ensure!(
        compressed.is_file(),
        "Dioxus must precompress the release WASM"
    );
    let metrics = json!({
        "profile": "web-release",
        "wasm": wasm.file_name().unwrap().to_string_lossy(),
        "wasm_bytes": wasm.metadata()?.len(),
        "brotli_bytes": compressed.metadata()?.len(),
        "brotli_limit_bytes": BROTLI_LIMIT,
        "sha256": sha256_file(wasm)?,
    });
    write_json(&public.parent().unwrap().join("size.json"), &metrics)?;
    println!("{metrics}");
    ensure!(
        metrics["brotli_bytes"].as_u64().unwrap() <= BROTLI_LIMIT,
        "WASM exceeds P5-12 size gate"
    );
    Ok(())
}

pub fn build_desktop(paths: &Paths, options: &Options) -> Result<PathBuf> {
    // Windows: pinned ONNX Runtime/DirectML (unless ORT_STATIC=1) and libheif are
    // required. Elsewhere only explicit ORT_DIR / HEIF_DIR are bundled.
    let (runtime, heif) = if cfg!(windows) {
        let (runtime, heif) = native_dirs(paths);
        let Some(heif) = heif else {
            bail!("Windows builds need libheif DLLs: run `cargo xtask fetch` or set HEIF_DIR.");
        };
        let runtime = runtime.filter(|_| env::var("ORT_STATIC").as_deref() != Ok("1"));
        (runtime, Some(heif))
    } else {
        (
            env::var_os("ORT_DIR").map(PathBuf::from),
            env::var_os("HEIF_DIR").map(PathBuf::from),
        )
    };
    if cfg!(target_os = "macos") && (runtime.is_some() || heif.is_some()) {
        bail!(
            "Bundling dylibs needs install-name relocation: use scripts/rust_port/build_desktop.py on macOS."
        );
    }
    let load_dynamic = runtime.is_some();

    if !options.skip_web {
        build_web_release(paths, options.offline)?;
    }
    let public = release_public(paths);
    let size: Value = serde_json::from_slice(
        &fs::read(public.parent().unwrap().join("size.json"))
            .context("No release web bundle; run without --skip-web")?,
    )?;
    let wasm = public
        .join("assets")
        .join(size["wasm"].as_str().context("size.json without wasm")?);
    ensure!(
        Some(sha256_file(&wasm)?.as_str()) == size["sha256"].as_str(),
        "Stale web size report"
    );
    ensure!(
        wasm.with_extension("wasm.br").metadata()?.len() <= BROTLI_LIMIT,
        "WASM exceeds P5-12 size gate"
    );

    let executable = cargo_build_desktop(paths, options, load_dynamic)?;
    let target = host_target(paths)?;
    let version = workspace_version(paths)?;
    let output = sub(&paths.repo, "out/desktop").join(format!(
        "{}-{target}",
        chrono::Utc::now().format("%Y%m%dT%H%M%S%6fZ")
    ));
    let stage = output.join("app");
    ensure!(!output.exists(), "{} already exists", output.display());
    fs::create_dir_all(&stage)?;
    let exe_name = executable.file_name().unwrap().to_owned();
    fs::copy(&executable, stage.join(&exe_name))?;
    copy_tree(&public, &stage.join("dist"))?;
    for name in ["LICENSE.md", "THIRD_PARTY_NOTICES.md"] {
        fs::copy(paths.repo.join(name), stage.join(name))?;
    }

    let (library_ext, runtime_name, heif_name) = if cfg!(windows) {
        ("dll", "onnxruntime.dll", "libheif.dll")
    } else if cfg!(target_os = "macos") {
        ("dylib", "libonnxruntime.dylib", "libheif.1.dylib")
    } else {
        ("so", "libonnxruntime.so", "libheif.so.1")
    };
    if let Some(runtime) = &runtime {
        for source in libraries(runtime, library_ext)? {
            fs::copy(&source, stage.join(source.file_name().unwrap()))?;
        }
        ensure!(
            stage.join(runtime_name).exists(),
            "Missing {runtime_name} in {}",
            runtime.display()
        );
    } else if cfg!(windows) {
        // ort's static Windows build copies its libraries beside the executable: DirectML and
        // the provider for a TensorRT the user installed, which loads the CUDA provider's DLL.
        for name in [
            "DirectML.dll",
            "onnxruntime_providers_shared.dll",
            "onnxruntime_providers_tensorrt.dll",
            "onnxruntime_providers_cuda.dll",
        ] {
            let source = executable.with_file_name(name);
            ensure!(
                source.is_file(),
                "The static ONNX Runtime build did not provide {name}"
            );
            fs::copy(&source, stage.join(name))?;
        }
    }
    if let Some(heif) = &heif {
        // Wheel builds hash DLL names and import their dependencies by those names.
        let found: Vec<PathBuf> = libraries(heif, library_ext)?
            .into_iter()
            .filter(|p| p.file_name().unwrap().to_string_lossy().starts_with("lib"))
            .collect();
        for source in &found {
            fs::copy(source, stage.join(source.file_name().unwrap()))?;
        }
        if !stage.join(heif_name).exists() {
            let primary = libheif_file(heif)
                .with_context(|| format!("Cannot select {heif_name} in {}", heif.display()))?;
            fs::copy(primary, stage.join(heif_name))?;
        }
        if let Some(notices) = heif_notices(heif) {
            copy_tree(
                &notices,
                &stage.join("licenses").join(format!(
                    "0-{}",
                    notices.file_name().unwrap().to_string_lossy()
                )),
            )?;
        }
    }
    if cfg!(windows) {
        let system =
            PathBuf::from(env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into()))
                .join("System32");
        for name in ["msvcp140.dll", "vcruntime140.dll", "vcruntime140_1.dll"] {
            ensure!(
                system.join(name).is_file(),
                "Missing Visual C++ redistributable: {name}"
            );
            fs::copy(system.join(name), stage.join(name))?;
        }
        if load_dynamic {
            ensure!(
                stage.join("DirectML.dll").is_file(),
                "Windows runtime must include DirectML.dll"
            );
        }
    }

    write_packager_config(paths, &output, &stage, &exe_name, &version, &target)?;
    let mut files = Vec::new();
    collect_files(&stage, &mut files)?;
    files.sort();
    let mut hashes = serde_json::Map::new();
    for file in files {
        let relative = file.strip_prefix(&stage)?.to_string_lossy().into_owned();
        hashes.insert(relative, Value::String(sha256_file(&file)?));
    }
    let manifest = json!({"version": version, "target": target, "development": options.dev,
                          "dynamic_ort": load_dynamic, "web": size, "files": hashes});
    write_json(&output.join("manifest.json"), &manifest)?;
    println!("{}", output.display());
    Ok(output)
}

fn cargo_build_desktop(paths: &Paths, options: &Options, load_dynamic: bool) -> Result<PathBuf> {
    let mut command = Command::new("cargo");
    command.args([
        "build",
        "-p",
        "omoide-desktop",
        "--locked",
        "--message-format=json-render-diagnostics",
    ]);
    if !options.dev {
        command.arg("--release");
    }
    if load_dynamic {
        command.args(["--features", "load-dynamic"]);
    }
    if options.offline {
        command.arg("--offline");
    }
    command
        .current_dir(&paths.rust)
        .env("PATH", search_path(paths))
        .stdout(Stdio::piped());
    println!("+ {}", describe(&command));
    let output = command.output().context("starting cargo")?;
    ensure!(output.status.success(), "cargo build failed");
    let mut executable = None;
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let Ok(message) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if message["reason"] == "compiler-artifact"
            && message["target"]["name"] == "omoide-desktop"
            && let Some(path) = message["executable"].as_str()
        {
            executable = Some(PathBuf::from(path));
        }
    }
    match executable {
        Some(path) if path.is_file() => Ok(path),
        _ => bail!("Cargo did not produce the desktop executable"),
    }
}

fn host_target(paths: &Paths) -> Result<String> {
    let output = Command::new("rustc")
        .arg("-vV")
        .current_dir(&paths.rust)
        .output()
        .context("starting rustc")?;
    let text = String::from_utf8_lossy(&output.stdout);
    text.lines()
        .find_map(|l| l.strip_prefix("host: "))
        .map(str::to_owned)
        .context("rustc -vV without host")
}

fn workspace_version(paths: &Paths) -> Result<String> {
    let manifest: toml::Value =
        toml::from_str(&fs::read_to_string(paths.rust.join("Cargo.toml"))?)?;
    manifest["workspace"]["package"]["version"]
        .as_str()
        .map(str::to_owned)
        .context("workspace version")
}

fn write_packager_config(
    paths: &Paths,
    output: &Path,
    stage: &Path,
    exe: &std::ffi::OsStr,
    version: &str,
    target: &str,
) -> Result<()> {
    let mut config: Value =
        serde_json::from_slice(&fs::read(sub(&paths.rust, "desktop/packager.json"))?)?;
    let mut resources: Vec<PathBuf> = fs::read_dir(stage)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    resources.retain(|p| p.file_name() != Some(exe));
    resources.sort();
    let text = |p: &Path| p.display().to_string();
    config["version"] = json!(version);
    config["binariesDir"] = json!(text(stage));
    config["outDir"] = json!(text(&output.join("installers")));
    config["targetTriple"] = json!(target);
    config["licenseFile"] = json!(text(&stage.join("LICENSE.md")));
    let brand = sub(&paths.rust, "assets/brand");
    let mut app_icon = brand.join("app-icon.png");
    if cfg!(target_os = "macos") {
        // cargo-packager maps PNG pixel sizes to .icns slots; 1024 px exists only as
        // 512@2x, which it selects by an "@2x" file stem ("No matching IconType" otherwise).
        let retina = output.join("app-icon@2x.png");
        fs::copy(&app_icon, &retina)?;
        app_icon = retina;
    }
    config["icons"] = json!([text(&brand.join("favicon.ico")), text(&app_icon)]);
    config["resources"] = Value::Array(
        resources
            .iter()
            .map(|p| json!({"src": text(p), "target": p.file_name().unwrap().to_string_lossy()}))
            .collect(),
    );
    if cfg!(target_os = "macos") {
        config["macos"]["frameworks"] = json!([]);
    }
    write_json(&output.join("Packager.json"), &config)
}

/// The libheif library in a folder (wheel builds add a hash to its name).
pub fn libheif_file(dir: &Path) -> Option<PathBuf> {
    let ext = if cfg!(windows) {
        ".dll"
    } else if cfg!(target_os = "macos") {
        ".dylib"
    } else {
        ".so"
    };
    let mut matches: Vec<PathBuf> = fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            let name = p.file_name().unwrap().to_string_lossy();
            name.starts_with("libheif") && name.contains(ext)
        })
        .collect();
    matches.sort();
    match matches.as_slice() {
        [one] => Some(one.clone()),
        many => many
            .iter()
            .find(|p| {
                p.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("libheif-")
            })
            .cloned(),
    }
}

pub fn has_libheif(dir: &Path) -> bool {
    libheif_file(dir).is_some()
}

/// License files shipped with the libheif DLLs: the pinned folder's `licenses/`,
/// or a wheel's `pillow_heif-*.dist-info/licenses` when HEIF_DIR is site-packages.
fn heif_notices(heif: &Path) -> Option<PathBuf> {
    let pinned = heif.join("licenses");
    if pinned.is_dir() {
        return Some(pinned);
    }
    let mut found: Vec<PathBuf> = fs::read_dir(heif)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            let name = p.file_name().unwrap().to_string_lossy();
            name.starts_with("pillow_heif-") && name.ends_with(".dist-info")
        })
        .map(|p| p.join("licenses"))
        .filter(|p| p.is_dir())
        .collect();
    found.sort();
    found.pop()
}

fn libraries(dir: &Path, ext: &str) -> Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let path = entry?.path();
        let name = path.file_name().unwrap().to_string_lossy();
        let matches = if ext == "so" {
            name.contains(".so")
        } else {
            name.ends_with(&format!(".{ext}"))
        };
        if matches && path.is_file() {
            found.push(path);
        }
    }
    Ok(found)
}

fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            collect_files(&entry.path(), out)?;
        } else {
            out.push(entry.path());
        }
    }
    Ok(())
}

fn write_json(path: &Path, value: &Value) -> Result<()> {
    fs::write(path, serde_json::to_string_pretty(value)? + "\n")?;
    Ok(())
}
