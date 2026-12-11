# Rust desktop preview (P6-3)

The native shell runs the same axum backend and release WASM frontend as Docker.
Windows uses WebView2 and DirectML, macOS uses WKWebView and CoreML, and Linux
uses WebKitGTK and CPU inference. This remains a preview: macOS, Intel macOS
runtime distribution, Linux X11/Wayland, and broader WebView/media validation
still need native hosts. P6-3 is not complete until those gates pass.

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
Linux normally uses the system `libheif1` package. macOS dylibs must have
relocatable dependency install names; verify them with `otool -L` on that host.
FFmpeg follows the existing configured-path/system/download behavior.

`--skip-web` reuses the existing hash-checked, size-checked release web bundle.
`--offline` passes Cargo's offline flag to both builds; Dioxus's own helper
installation may still need network/cache access. `--dev` stages a development
executable and refuses installer generation.

For this Windows development machine:

```powershell
python scripts/rust_port/build_desktop.py --skip-web --offline --load-dynamic `
  --runtime-dir .venv/Lib/site-packages/onnxruntime/capi `
  --heif-dir .venv/Lib/site-packages `
  --notices-dir .venv/Lib/site-packages/pillow_heif-1.8.1.dist-info/licenses
```

The Python wheel is only an explicit source for native runtime DLLs here. The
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
The Windows package is named **Omoide Rust Preview**: NSIS derives registry and
shortcut names from the product name, so the preview must not replace a Python
installation. macOS packaging requests ad-hoc signing; the existing root
README's Gatekeeper instructions still apply. Release publishing and workflow
integration remain P6-4.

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
