use std::path::Path;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=DEVELOPER_DIR");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos")
        || std::env::var_os("CARGO_FEATURE_LOAD_DYNAMIC").is_some()
    {
        return;
    }

    // CoreML's @available checks need compiler-rt. Rust's debug link can
    // supply a weak copy, but thin LTO drops it in the release build (F317).
    // Record the archive for every final consumer of this crate, including
    // server/desktop binaries and tests, without bundling it into our rlib.
    let output = Command::new("xcrun")
        .args(["clang", "--print-resource-dir"])
        .output()
        .expect("macOS static ONNX Runtime requires Xcode Command Line Tools (xcrun clang)");
    assert!(
        output.status.success(),
        "xcrun clang --print-resource-dir failed"
    );
    let resource = String::from_utf8(output.stdout).expect("Clang resource path is not UTF-8");
    let directory = Path::new(resource.trim()).join("lib/darwin");
    assert!(
        directory.join("libclang_rt.osx.a").is_file(),
        "Clang's libclang_rt.osx.a is missing from {}; install Xcode Command Line Tools",
        directory.display()
    );
    println!("cargo:rustc-link-search=native={}", directory.display());
    println!("cargo:rustc-link-lib=static:-bundle=clang_rt.osx");
}
