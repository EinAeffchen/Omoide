# Rust desktop preview (P6-3)

Native builds require JPEG SIMD. The desktop build helper automatically
provisions verified portable NASM 2.16.03 on Windows; `--offline` uses the
existing verified cache. Linux/Intel macOS require `nasm` on PATH, and
Apple Silicon builds use NEON. A missing SIMD build prerequisite fails the
build instead of silently producing a slow scalar JPEG decoder.

The native shell runs the same axum backend and release WASM frontend as Docker.
Windows uses WebView2 and DirectML, macOS uses WKWebView and CoreML, and Linux
uses WebKitGTK and CPU inference. This remains a preview: macOS, Intel macOS
runtime distribution, Linux X11/Wayland, and broader WebView/media validation
still need native hosts. P6-3 is not complete until those gates pass.

`rust/target/release/omoide-desktop.exe` is a Cargo compilation output, not a
complete app folder. Use an installer or the executable under the packaging
helper's `out/desktop/<build>/app/` folder. A missing `dist/index.html` now stops
startup with a native message explaining how to obtain the complete package.

The launcher shows a loading window before opening the profile, binds only to
`127.0.0.1`, and reuses its last available port to preserve browser preferences.
A kernel-held lock allows one desktop process per configuration directory;
another launch focuses that window. A crashed process leaves no permanent lock.
The window closes the server and runs task cleanup. Startup failures appear in
the window and `<config-dir>/logs/boot.log`; normal logs follow the active
profile's `logs/omoide.log`.

Folder browsing uses the native dialog on the UI thread. Selection returns
`{"path":"..."}` and cancellation `{"path":""}`. The Dioxus app exposes Browse
buttons for media folders, profiles and person exports inside the native shell.
Manual paths remain available. External HTTP/HTTPS links open in the system
browser. Other external navigation schemes are refused.

## Build and stage

Run on the target OS. Install the toolchain and web tools pinned in PLAN.md.
Windows static ONNX builds require MSVC >=14.40. On an older toolset, use
`--load-dynamic --runtime-dir <folder>` with ONNX Runtime >=1.24; the Windows
runtime must include `DirectML.dll`. Intel macOS requires an explicitly supplied
compatible ONNX Runtime (`--load-dynamic`); there is no pinned static prebuilt.

```sh
python scripts/rust_port/build_desktop.py --heif-dir <native-library-directory>
```

The helper builds the release web frontend and native executable, then creates
a fresh `out/desktop/<timestamp>-<target>/app/` folder with `dist/`, native
libraries, license/notice files, a SHA-256 manifest and generated Packager.json.
It never copies profiles or models. Windows requires `--heif-dir` with libheif
and its decoder dependencies. Hashed pillow-heif DLL dependencies retain their
names; the main library is also provided as `libheif.dll`. Use `--notices-dir`
for the matching libraries' original license/notice directories (repeatable).
The hosted builds obtain the reference libheif 1.23.6 libraries from pinned
pillow-heif 1.8.1 wheels and verify native dependency loading. Linux libraries
use a sibling-library RPATH. macOS packaging rewrites bundled dylib dependencies
to `@loader_path`, signs them and places them under `Contents/Frameworks`.
The macOS release targets Apple Silicon and macOS 14 or newer; Intel builds
remain the separate ONNX Runtime distribution question in PLAN.md (R10).
FFmpeg follows the existing configured-path/system/download behavior.

`--skip-web` reuses the existing hash-checked, size-checked release web bundle.
`--offline` passes Cargo's offline flag to both builds; Dioxus's own helper
installation may still need network/cache access. `--dev` stages a development
executable and refuses installer generation.

For local development use `make rust-desktop` (`cargo xtask desktop
[--dev] [--skip-web] [--offline]` from `rust/`) instead. It stages the same
folder without Python: on Windows it uses ONNX Runtime 1.24.4 with DirectML
(`--load-dynamic`) and libheif 1.23.6 from the `onnxruntime-directml` and
`pillow-heif` 1.8.1 wheels, downloaded once into `out/tools/` and checked
against pinned SHA-256 digests (a wheel is a zip; only its DLLs and license
files are extracted). `ORT_DIR` / `HEIF_DIR` select other folders and
`ORT_STATIC=1` links ONNX Runtime statically. It does not build installers.

The wheels are only a source for native runtime DLLs here. The
resulting application runs independently of Python and the repository.

Windows uses the installed Evergreen WebView2 runtime by default. For a fixed
runtime, set WebView2's `WEBVIEW2_BROWSER_EXECUTABLE_FOLDER` to its extracted
directory before launch. `OMOIDE_WEBVIEW_DISABLE_GPU=1` disables WebView2 GPU
rendering when needed; it does not change inference provider preferences.

## Installers

Use cargo-packager **0.11.8**, or the npm binding **0.11.2**:

```sh
npm install --prefix out/tools/packager --no-save @crabnebula/packager@0.11.2
python scripts/rust_port/build_desktop.py <build-options> --formats nsis --packager-module out/tools/packager/node_modules/@crabnebula/packager
```

The structured npm API avoids its Windows `--config <file>` path bug. Native
formats are `nsis,wix` on Windows, `app,dmg` on macOS and `deb,appimage` on Linux.
Without `--packager-module`, the helper calls `cargo-packager --config ...`.
Build formats on their own OS; tool downloads may need network access.
The packages are named **Omoide**. NSIS derives the registry and shortcut
names from the product name, so 1.0 installs next to an earlier "Omoide Rust
Preview" package rather than replacing it. The bundle identifier keeps its
`.rust` suffix so macOS still treats 1.0 as the same app. macOS packaging requests ad-hoc signing; the existing root
README's Gatekeeper instructions still apply. The hosted release workflow is
implemented below; its first successful GitHub run remains the P6-4 gate.

## Hosted release builds

`.github/workflows/rust-release.yml` runs on relevant pushes/PRs, version tags,
and manual dispatch. It builds the shared release web bundle once on Ubuntu
24.04, then builds/packages Windows (`windows-2022`, x64), Linux
(`ubuntu-24.04`, x64) and macOS (`macos-15`, Apple Silicon) natively.

- Windows: NSIS installer and complete ZIP folder, including DirectML and HEIF.
- Linux: deb, AppImage and complete tar.gz folder.
- macOS: ad-hoc signed app ZIP and DMG, including bundled HEIF dylibs.

Each platform uploads its manifests/checksums and startup diagnostics. The
native smoke installs the Windows/deb package or runs the macOS app bundle,
uses a fresh profile with model downloads disabled, waits for the actual WASM
UI plus API, and checks server cleanup. Linux uses Xvfb/X11; Wayland and actual
DirectML/CoreML inference/fullscreen/performance remain the P6-3/P7 hardware
checks. CI does not download multi-GB ML weights or use personal profiles.

Version tags must match the Rust workspace version and every local Cargo.lock
entry. `make release V=patch` (`cargo xtask release`) prepares the
version/changelog commit and tag and pushes them atomically (`make push` repeats
only the push; `DRY_RUN=1` changes nothing). GitHub then attaches packages from all
three targets to that release and publishes versioned CPU/GPU multi-platform
images as `ghcr.io/einaeffchen/omoide:<version>-cpu` and `:<version>-gpu`; stable
releases also move `:latest` (CPU) and `:latest-gpu`, which the root Compose files pull.
The image jobs push only `candidate-<commit>-<flavor>`; the release job copies those
manifests to the public tags (`docker buildx imagetools create`, no rebuild) after all
three desktop packages and both images succeeded, then creates the GitHub release, so
a version's images and installers are published together from the same commit.
Manual dispatch builds desktop artifacts without publishing; its optional
`build_images` input also checks the container builds. The existing PyInstaller
Container images are published only to ghcr.io; Docker Hub is no longer updated.

`scripts/rust_port/build_desktop.py --result-file <path>` writes its output
paths as JSON for CI. `cargo xtask ci-metadata` verifies the tag against the
workspace version and `cargo xtask release notes` prints the release notes;
`ci_release.py` installs pinned web tools, checks native libraries, and collects complete release artifacts.
The desktop diagnostic flag `--smoke-test <report.json>` requires an explicit
`--config-dir`; it exits automatically after rendering the app, on startup
failure, or after a 60 second watchdog timeout. `ci_smoke_desktop.py --binary`
can test a staged app locally without replacing an existing installation.

Hosted results are only known after this workflow is pushed and run. Do not
mark P6-3 or P6-4 complete based solely on local Windows checks or YAML lint.

## Verify with disposable data

Always use a fresh path under `out/`. Never test with the M: profile.
Before first launch, create a `config.yaml` that disables model prewarming:

```yaml
processors:
  image_embedding_processor_active: false
  face_processor_active: false
tagging:
  auto_tagging: false
```

Launch the staged or installed executable with `--config-dir <absolute-fresh-path>`.
`--static-dir <absolute-path>` is available for development; packaged apps find
their own `dist/` independently of the working directory. Read `desktop-port`
in that config directory to find the loopback port. Then run:

```sh
.venv/Scripts/python.exe scripts/rust_port/smoke_desktop.py --url http://127.0.0.1:<port> --profile out/<fresh-path> --models <model-cache-to-copy>
```

The helper refuses profiles outside workspace `out/`, copies only the reference
CLIP cache, generates synthetic PNG/HEIC/video, runs real scans/processing/text
inference, requires DirectML/CoreML in session logs when models are supplied,
compares HEIC thumbnail pixels and checks packaged WASM delivery. Reports remain
in the disposable profile. It leaves the app open for native inspection.

Also verify native folder selection/cancellation and profile/export Browse,
file reveal/default-app/Tinge launching, fullscreen video, map/graph rendering,
10k scrolling, second-launch focus, clean shutdown/restart with the same data
and port, and visible startup errors. Chrome tests alone do not satisfy these
native checks. Linux must be checked under both X11 and Wayland; macOS must
show actual CoreML sessions. Keep those platform gates open in PLAN.md.
