//! Pinned build tools and native runtime libraries, unpacked under `out/tools/`.
//!
//! Every archive is checked against its SHA-256 before anything is extracted.
//! Pins for the web tools match docs/rust-port/PLAN.md §4.0; the ONNX Runtime
//! and libheif DLLs come from the same PyPI wheels the Python app used (a
//! wheel is a plain zip, so no Python is needed to unpack it).

use std::fs;
use std::io::{Cursor, Read};
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use sha2::{Digest, Sha256};

pub enum Format {
    Zip,
    TarGz,
}

/// One pinned download. Archive members under `from` are written to
/// `out/tools/<dir>/<to>/<rest of the member path>`.
pub struct Pin {
    pub name: &'static str,
    pub url: &'static str,
    pub sha256: &'static str,
    pub format: Format,
    pub dir: &'static str,
    pub extract: &'static [(&'static str, &'static str)],
    /// Present once the tool is installed (relative to `out/tools/<dir>`).
    pub marker: &'static str,
}

pub const NASM_VERSION: &str = "2.16.03";
pub const ORT_DIR: &str = "onnxruntime-directml-1.24.4";
pub const HEIF_DIR: &str = "pillow-heif-1.8.1";

/// Windows x86_64 pins. Other platforms use system packages (rust/desktop/README.md).
pub const WINDOWS: &[Pin] = &[
    Pin {
        name: "dioxus-cli 0.7.11",
        url: "https://github.com/DioxusLabs/dioxus/releases/download/v0.7.11/dx-x86_64-pc-windows-msvc.zip",
        sha256: "a0a102ccaeae46229fb5f26bc2aa6571eab639e676d91569276120f95f9031b4",
        format: Format::Zip,
        dir: "dioxus-0.7.11",
        extract: &[("dx.exe", "")],
        marker: "dx.exe",
    },
    Pin {
        name: "wasm-bindgen 0.2.130",
        url: "https://github.com/wasm-bindgen/wasm-bindgen/releases/download/0.2.130/wasm-bindgen-0.2.130-x86_64-pc-windows-msvc.tar.gz",
        sha256: "844d23f1b56097549b936dd2e0d561fadebc1e8c9e985d5068b6b919654104ad",
        format: Format::TarGz,
        dir: "wasm-bindgen-0.2.130",
        extract: &[("", "")],
        marker: "wasm-bindgen-0.2.130-x86_64-pc-windows-msvc/wasm-bindgen.exe",
    },
    Pin {
        name: "binaryen 133",
        url: "https://github.com/WebAssembly/binaryen/releases/download/version_133/binaryen-version_133-x86_64-windows.tar.gz",
        sha256: "17a2cbeac6b5693c5fbafab3838d3c65fd9c1eb38b05f5baec6c657e8c84995b",
        format: Format::TarGz,
        dir: "binaryen-133",
        extract: &[("", "")],
        marker: "binaryen-version_133/bin/wasm-opt.exe",
    },
    Pin {
        name: "nasm 2.16.03",
        url: "https://www.nasm.us/pub/nasm/releasebuilds/2.16.03/win64/nasm-2.16.03-win64.zip",
        sha256: "3ee4782247bcb874378d02f7eab4e294a84d3d15f3f6ee2de2f47a46aa7226e6",
        format: Format::Zip,
        dir: "nasm-2.16.03",
        extract: &[
            ("nasm-2.16.03/nasm.exe", "nasm-2.16.03"),
            ("nasm-2.16.03/LICENSE", "nasm-2.16.03"),
        ],
        marker: "nasm-2.16.03/nasm.exe",
    },
    Pin {
        name: "ONNX Runtime 1.24.4 with DirectML",
        url: "https://files.pythonhosted.org/packages/60/53/2bd2696fac19cf8ca55496a0bcfe431f3aff9579eabbb0e231dc238acf6f/onnxruntime_directml-1.24.4-cp313-cp313-win_amd64.whl",
        sha256: "2f1031cb2281e5b27cca9efe0b9399317c7286e4d226f7a79d4ab79bbd94d19e",
        format: Format::Zip,
        dir: ORT_DIR,
        extract: &[
            ("onnxruntime/capi/onnxruntime.dll", ""),
            ("onnxruntime/capi/onnxruntime_providers_shared.dll", ""),
            ("onnxruntime/capi/DirectML.dll", ""),
            ("onnxruntime/LICENSE", "licenses"),
            ("onnxruntime/ThirdPartyNotices.txt", "licenses"),
        ],
        marker: "onnxruntime.dll",
    },
    Pin {
        name: "libheif 1.23.6 (pillow-heif 1.8.1)",
        url: "https://files.pythonhosted.org/packages/37/b5/42eda6f5a7894276592c2b499caad152b057f62b4e1dabab26d808cd0c71/pillow_heif-1.8.1-cp313-cp313-win_amd64.whl",
        sha256: "f2110c6f9ec02efecf52a979addaf5734770e55ca29705ce0c3f0e588db5e6b5",
        format: Format::Zip,
        dir: HEIF_DIR,
        extract: &[
            ("pillow_heif-1.8.1.data/platlib/", ""),
            ("pillow_heif-1.8.1.dist-info/licenses/", "licenses"),
        ],
        marker: "libheif-18c57b017b404cb1ef96dee8a6eef027.dll",
    },
];

/// The executable inside the pinned NASM archive (checked after extraction too).
const NASM_EXE_SHA256: &str = "a93276636266516421cc9b422f47476c21f7a2949f1ae251556b2f1d33a3be04";

pub fn pins() -> &'static [Pin] {
    if cfg!(all(windows, target_arch = "x86_64")) {
        WINDOWS
    } else {
        &[]
    }
}

pub fn installed(tools: &Path, pin: &Pin) -> bool {
    tools.join(pin.dir).join(pin.marker).is_file()
}

/// Downloads every missing pin. Returns how many were fetched.
pub fn ensure_all(tools: &Path, offline: bool) -> Result<usize> {
    let missing: Vec<&Pin> = pins().iter().filter(|p| !installed(tools, p)).collect();
    if missing.is_empty() {
        return Ok(0);
    }
    if offline {
        let names: Vec<_> = missing.iter().map(|p| p.name).collect();
        bail!(
            "Missing pinned tools ({}); run `cargo xtask fetch` before an offline build.",
            names.join(", ")
        );
    }
    let client = reqwest::blocking::Client::builder()
        .user_agent("omoide-build")
        .timeout(std::time::Duration::from_secs(600))
        .build()?;
    for pin in &missing {
        fetch(&client, tools, pin).with_context(|| format!("fetching {}", pin.name))?;
    }
    Ok(missing.len())
}

fn fetch(client: &reqwest::blocking::Client, tools: &Path, pin: &Pin) -> Result<()> {
    println!("Downloading {} …", pin.name);
    let response = client.get(pin.url).send()?.error_for_status()?;
    let data = response.bytes()?;
    let actual = hex(&Sha256::digest(&data));
    ensure!(
        actual == pin.sha256,
        "SHA-256 mismatch for {}: expected {}, got {actual}",
        pin.url,
        pin.sha256
    );

    // Unpack beside the final folder, then swap it in, so an interrupted run
    // never leaves a folder that looks installed.
    let partial = tools.join(format!(".partial-{}", pin.dir));
    if partial.exists() {
        fs::remove_dir_all(&partial)?;
    }
    fs::create_dir_all(&partial)?;
    let mut written = 0;
    let mut place = |member: &str, contents: &mut dyn Read| -> Result<()> {
        let Some(target) = destination(&partial, pin, member)? else {
            return Ok(());
        };
        fs::create_dir_all(target.parent().expect("inside the partial folder"))?;
        let mut file = fs::File::create(&target)?;
        std::io::copy(contents, &mut file)?;
        written += 1;
        Ok(())
    };
    match pin.format {
        Format::Zip => {
            let mut archive = zip::ZipArchive::new(Cursor::new(&data[..]))?;
            for index in 0..archive.len() {
                let mut entry = archive.by_index(index)?;
                if entry.is_file() {
                    let name = entry.name()?.into_owned();
                    place(&name, &mut entry)?;
                }
            }
        }
        Format::TarGz => {
            let mut archive =
                tar::Archive::new(flate2::read::GzDecoder::new(Cursor::new(&data[..])));
            for entry in archive.entries()? {
                let mut entry = entry?;
                if entry.header().entry_type().is_file() {
                    let name = entry.path()?.to_string_lossy().replace('\\', "/");
                    place(&name, &mut entry)?;
                }
            }
        }
    }
    ensure!(written > 0, "nothing extracted from {}", pin.url);
    ensure!(
        partial.join(pin.marker).is_file(),
        "unexpected archive layout: {} missing",
        pin.marker
    );
    if pin.dir.starts_with("nasm-") {
        let exe = fs::read(partial.join(pin.marker))?;
        ensure!(
            hex(&Sha256::digest(&exe)) == NASM_EXE_SHA256,
            "NASM executable SHA-256 mismatch"
        );
    }

    let final_dir = tools.join(pin.dir);
    if final_dir.exists() {
        fs::remove_dir_all(&final_dir)?;
    }
    fs::rename(&partial, &final_dir)?;
    println!("  {} files in {}", written, final_dir.display());
    Ok(())
}

/// Where an archive member goes, or `None` when the pin does not want it.
fn destination(root: &Path, pin: &Pin, member: &str) -> Result<Option<PathBuf>> {
    for (from, to) in pin.extract {
        let Some(rest) = member.strip_prefix(from) else {
            continue;
        };
        let rest = if rest.is_empty() {
            member.rsplit('/').next().unwrap_or(member)
        } else {
            rest
        };
        let relative = Path::new(to).join(rest);
        ensure!(
            relative
                .components()
                .all(|c| matches!(c, Component::Normal(_))),
            "unsafe archive path: {member}"
        );
        return Ok(Some(root.join(relative)));
    }
    Ok(None)
}

pub fn sha256_file(path: &Path) -> Result<String> {
    Ok(hex(&Sha256::digest(fs::read(path)?)))
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn members_map_to_their_pinned_folders() {
        let root = Path::new("root");
        let heif = WINDOWS.iter().find(|p| p.dir == HEIF_DIR).unwrap();
        let dll = destination(root, heif, "pillow_heif-1.8.1.data/platlib/libheif-x.dll").unwrap();
        assert_eq!(dll, Some(root.join("libheif-x.dll")));
        let notice = destination(
            root,
            heif,
            "pillow_heif-1.8.1.dist-info/licenses/LICENSE.txt",
        )
        .unwrap();
        assert_eq!(notice, Some(root.join("licenses/LICENSE.txt")));
        assert_eq!(
            destination(root, heif, "pillow_heif/__init__.py").unwrap(),
            None
        );

        let ort = WINDOWS.iter().find(|p| p.dir == ORT_DIR).unwrap();
        let license = destination(root, ort, "onnxruntime/LICENSE").unwrap();
        assert_eq!(license, Some(root.join("licenses/LICENSE")));
        assert_eq!(
            destination(root, ort, "onnxruntime/capi/onnxruntime_pybind11_state.pyd").unwrap(),
            None
        );

        let tool = WINDOWS.iter().find(|p| p.dir == "binaryen-133").unwrap();
        assert!(destination(root, tool, "../evil.exe").is_err());
    }
}
