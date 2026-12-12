//! Embed the application icon in Windows executables as well as the window.
use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=app.rc");
    println!("cargo:rerun-if-changed=../../assets/brand/favicon.ico");
    for name in [
        "RC",
        "WindowsSdkDir",
        "WindowsSDKVersion",
        "ProgramFiles(x86)",
    ] {
        println!("cargo:rerun-if-env-changed={name}");
    }
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    assert_eq!(
        env::var("CARGO_CFG_TARGET_ENV").as_deref(),
        Ok("msvc"),
        "Windows desktop packaging requires the MSVC toolchain"
    );
    let output = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("app.res");
    let compiler = resource_compiler();
    let status = Command::new(&compiler)
        .args(["/nologo", "/fo"])
        .arg(&output)
        .arg("app.rc")
        .status()
        .unwrap_or_else(|error| panic!("Cannot run {}: {error}", compiler.display()));
    assert!(
        status.success(),
        "Windows application icon compilation failed"
    );
    println!(
        "cargo:rustc-link-arg-bin=omoide-desktop={}",
        output.display()
    );
}

fn resource_compiler() -> PathBuf {
    if let Some(compiler) = env::var_os("RC") {
        return compiler.into();
    }
    // Use the host architecture: rc.exe runs during the build, even when the
    // executable targets another Windows architecture.
    let host = env::var("HOST").unwrap();
    let arch = if host.starts_with("aarch64") {
        "arm64"
    } else if host.starts_with("x86_64") {
        "x64"
    } else {
        "x86"
    };
    let sdk = env::var_os("WindowsSdkDir").map(PathBuf::from).or_else(|| {
        env::var_os("ProgramFiles(x86)").map(|root| PathBuf::from(root).join("Windows Kits/10"))
    });
    if let Some(sdk) = sdk {
        let bin = sdk.join("bin");
        if let Ok(version) = env::var("WindowsSDKVersion") {
            let compiler = bin
                .join(version.trim_end_matches(['\\', '/']))
                .join(arch)
                .join("rc.exe");
            if compiler.is_file() {
                return compiler;
            }
        }
        let mut versions: Vec<_> = std::fs::read_dir(&bin)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().starts_with("10."))
            .map(|entry| entry.path().join(arch).join("rc.exe"))
            .filter(|path| path.is_file())
            .collect();
        versions.sort();
        if let Some(compiler) = versions.pop() {
            return compiler;
        }
    }
    // Developer shells and cross-build setups can also provide rc on PATH.
    PathBuf::from("rc.exe")
}
