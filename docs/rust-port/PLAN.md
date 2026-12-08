# Omoide → Rust Port: Master Plan

> **Living document.** It is the single source of truth for porting Omoide from
> Python/FastAPI + React to Rust (axum backend) + Dioxus (WASM web frontend),
> shipped through Docker. Several chats/agents work from it, so it must be kept
> accurate. **Read §0 before you change anything.**

- Created: 2026-12-06, from Python codebase v0.7.7 (commit `26f4e40`)
- Current phase: **Phase 3: Media and tasks** (Phases 0–1 done; Phase 2 done except P2-4's P3-dependent parts; P3-1 ffmpeg, P3-2 decoding, P3-3 thumbnails, P3-4 scenes/video frames and P3-5 EXIF/XMP and P3-5b geotag writes done; P3-6 processors done (loop, EXIF, blur, embeddings, faces, auto tagging); P3-7 scan, cleanup and chain done; P3-8 clustering done; P3-9 tasks done (duplicates, blur scores, events, places, video conversion, face backfills, person export); P3-10 scheduler next; Phase 5 frontend can start in parallel)
- Last updated: 2026-12-08

---

## 0. How to use and update this document

### 0.1 Before starting work
1. Read §1 (constraints), then the section for the task you're taking.
2. Choose a task from §12 (Task Board) whose dependencies are `✅`. Set its status to `🚧`
   and put your chat/date in the *Owner* column **before** you start, so two chats don't take the same task.
3. Python is the reference implementation. When this plan and the Python code
   disagree, the **Python code wins**. Fix the plan in the same step and record the
   correction in §14 (Decision Log).

### 0.2 After every implementation step (required)
Update the following **in the same commit as the code**:
1. Task status in §12 (`⬜ → 🚧 → ✅`, or `⛔ blocked` with a reason).
2. A dated entry in §15 (Progress Log): what was done, files/crates touched, test
   results (parity numbers when relevant), and anything left over.
3. When a design choice was made or changed, an entry in §14 (Decision Log).
4. When an API route, page, or model was ported, its row in the inventory tables
   (§8.3, §9.3, §5).
5. "Current phase" and "Last updated" at the top of this file.
6. New risks or open questions go in §13.
7. **Every finding goes in §16 (Findings log)**: Python bugs or accidental behavior, every behavioral difference between Rust and Python (deliberate or accepted), plan corrections, and cleanups done along the way (in the Python repo, scripts, docs or the port itself). Log it when found, even if nothing is changed. A finding that leads to a decision also gets a §14 entry.

### 0.3 Status legend
`⬜` not started · `🚧` in progress · `✅` done (acceptance criteria met) · `⛔` blocked · `➖` dropped (explain in §14)

### 0.4 Rules
- Never change user data while testing. **Never use the `M:` profile.** The **default profile (`%APPDATA%\omoide`) is the development profile** (confirmed by the user 2026-12-06). The Full profile may only be used as a copy. Generators work on temp copies via `scripts/rust_port/_isolate.py` (see memory `smol-test-data-policy`).
- **Never import `app` in Python without isolation**, not even in a one-liner. With `M:` unmounted, the app rewrites `%APPDATA%\omoide\bootstrap.yaml` (`active_profile`). It happened once during P0-5 and was restored byte-exact.
- **Replicate first, optimize later** (user decision 2026-12-06): the Rust port reproduces everything the Python + React app does, including auto-downloading missing models. Improvements go to §13 as later work.
- **Bugs are fixed, not carried over** (user decision 2026-12-07): when a finding is a real bug (Python or a library it uses misbehaves), the Rust port does the intended thing instead of replicating it. Every such fix gets a row in **§16.1 (Fixed in the rebuild)**, its finding's handling becomes **fixed**, and the parity test compares against Python *with the same fix applied* (patched in the generator) wherever that is possible, so the check stays exact. Quirks and contract shapes the frontend relies on are still replicated; optimizations still wait for §13.1.
- Leave the Python app untouched until cutover (Phase 7). The Rust code goes in the new `rust/` workspace.
- Every ML component must pass its parity test (§10) before anything depends on it.
- Pin all crate versions in `rust/Cargo.toml` `[workspace.dependencies]`. Versions
  named in this plan are what was *expected at planning time*. Check them at kickoff
  and record the pins in §14.
- User-facing changes go in `CHANGELOG.md` → Unreleased (see memory `smol-release-changelog`).

---

## 1. Hard constraints (compatibility requirements)

An existing Omoide user must be able to point the Rust build at their data directory and keep **everything**, without reprocessing.

| # | Constraint | Why |
|---|---|---|
| C1 | Read and write the **existing SQLite DB** (schema at Alembic head **`f0a1b2c3d4e5`** (`add_tagging_feedback`), verified in P0-4; see `docs/rust-port/schema/HEAD`). Real DBs can **drift** from the fresh-head schema (§6.1) | No re-import |
| C2 | Keep the **embeddings in sqlite-vec tables** byte-compatible: little-endian `float32` blobs, L2-normalized, same dimensions | No re-embedding (hours to days of GPU time) |
| C3 | Make **CLIP preprocessing and inference** numerically match (cosine ≥ 0.999) | New embeddings must be comparable with stored ones |
| C4 | Make **ArcFace embeddings** match (cosine ≥ 0.995) and keep the **same recognition model** (`w600k_r50` from buffalo_l) | Existing persons and clusters stay valid |
| C5 | Make **phash** bit-identical for images | `Media.phash` is stored and used for duplicate grouping |
| C6 | Keep the same **`config.yaml`** keys and semantics, plus the profiles mechanism | Settings carry over. Configuration-page settings live in `AppSettings`/`config.yaml`, **never** in `localStorage` (memory `smol-settings-page-persistence`) |
| C7 | Keep the same **models directory layout** (`<models_dir>/clip/<repo-name>/…`, InsightFace `models/buffalo_l/…`, `ram/recognize-anything-plus-model-ONNX/…`) | No re-download (H-14 alone is several GB) |
| C8 | Keep the same **thumbnail layout** (`thumb_dir`, numbered sub-folders of `thumb_dir_folder_size`, `<media_id>.jpg`, face thumbs `<stem>_ins_<i>_<ts>.jpg`) | Thumbnails reused |
| C9 | Keep the same **HTTP API contract** (paths, query params, JSON shapes) until both halves are ported | Lets frontend and backend be ported independently |
| C10 | **Presentation mode**: only `GET/HEAD/OPTIONS` pass, plus endpoints explicitly marked read-only (e.g. search by image). **Auto-scan must keep importing** in presentation mode (memory `smol-presentation-mode-intent`) | Existing behaviour |
| C11 | Keep the same Docker interface: port 8123, `/app/data`, `/app/media`, env-file, uid/gid 1000, CPU/GPU flavors, amd64 + arm64 | Drop-in image replacement |
| C12 | Inject runtime config into `index.html` as `window.runtimeConfig` (keys in §8.4) | The frontend reads its feature flags from there |

---

## 2. Current system inventory (reference)

| Area | Python files | Size |
|---|---|---|
| API routers | `app/api/**` (22 + 8 media + 6 person files) | ~6k lines |
| Tasks / pipeline | `app/tasks/*` (21 files) | ~5k lines |
| Processors | `app/processors/*` (exif 0, blur 5, embedding 10, faces 20, auto_tagger 30; duplicates is task-only) | ~2k lines |
| ML glue | `clip_onnx.py`, `ram_onnx.py`, `ram_models.py`, `tagging*.py`, `tasks/clustering_algorithms.py`, `tasks/face_matching.py`, `phash.py`, `accelerators.py` | ~2.5k lines |
| Media | `frames.py`, `thumbnails.py`, `media_files.py`, `conversion.py`, `ffmpeg.py`, `raw.py`, `xmp.py` | ~2.5k lines |
| Config / DB | `config/*`, `database.py`, `models.py`, `alembic/*` (18 migrations) | ~1.7k lines |
| Desktop | `binary_launcher.py`, `main.py` (pywebview + PySide6) | ~1.2k lines |
| **Backend total** | | **~22k lines of Python** |
| Frontend | `frontend/src` (31 pages, 64 components + `configuration/` 18 + `home/` 5, 25 services, 9 hooks, 2 stores) | **~28.5k lines of TSX** |
| Tests | `tests/test_ram_models.py`, `test_tag_detection.py`, `test_tagging.py`, `test_xmp.py`; `frontend/tests/tagging.test.tsx` | small |

Third-party Python packages and their Rust replacements: §7.

---

## 3. Target architecture

### 3.1 Decision: CSR Dioxus + REST, not Dioxus fullstack
- The Dioxus app is built with `dx bundle --platform web --release` into static files (`index.html`, `.wasm`, JS glue, assets).
- `omoide-server` (axum) serves `/api/**`, `/thumbnails/**`, `/originals/**`, plus the static bundle and an SPA fallback that injects `window.runtimeConfig`.
- **Why:** it keeps C9. The Dioxus frontend can be developed against the running Python backend, and the Rust backend can be tested with the existing React frontend. Each half can ship separately, and contract tests compare both backends.
- Request and response types live in `omoide-types`, which compiles for both `x86_64/aarch64` and `wasm32-unknown-unknown`.

### 3.2 Workspace layout (`rust/`)

```
rust/
  Cargo.toml                 # [workspace], [workspace.dependencies] pins, profiles
  rust-toolchain.toml        # pinned stable + wasm32-unknown-unknown target
  crates/
    omoide-types/            # serde DTOs (wasm-safe: no tokio/sqlx), enums, query structs
    omoide-config/           # AppSettings ⇄ config.yaml, profiles, env overrides, paths
    omoide-db/               # sqlx pool, migrations, sqlite-vec registration, repositories
    omoide-ml/               # ort session factory, clip, faces, ram, tagging, cluster, phash, blur, scenes
    omoide-media/            # ffmpeg/ffprobe, decode (image/heif/raw), thumbnails, exif, xmp, conversion
    omoide-tasks/            # processor trait + registry, pipeline, task state, scheduler, all task fns
    omoide-server/           # axum app, routes, presentation guard, static/SPA, file serving (bin)
    omoide-web/              # Dioxus web app (bin, wasm32)
    omoide-desktop/          # tao/wry window + in-process server (bin, replaces pywebview/Qt)
  tools/
    parity/                  # Rust side of the parity harness (reads fixtures, asserts tolerances)
    contract/                # replays recorded HTTP requests against two backends and diffs JSON
docs/rust-port/
  PLAN.md                    # this file
  openapi.json               # GENERATED (P0-2) FastAPI contract in declaration order; input of gen_types.py
  schema/                    # GENERATED (P0-4) baseline.sql, alembic_head_full.sql, HEAD
  fixtures/                  # (gitignored large files) parity fixtures; README describes generation
scripts/rust_port/
  _isolate.py                # REQUIRED first import: points APPDATA/XDG_CONFIG_HOME at a temp
                             # profile and strips OMOIDE_*/IS_DOCKER env, so importing `app` never
                             # touches real profiles. assert_isolated(root) double-checks the paths
  export_openapi.py          # ✅ dumps FastAPI OpenAPI JSON (P0-2)
  gen_types.py               # ✅ openapi.json -> omoide-types/src/generated.rs + test dispatch (P1-3)
  dump_baseline_schema.py    # ✅ fresh DB → alembic head → schema files; --compare <db> diffs a COPY (P0-4)
  dump_parity_fixtures.py    # Python reference dumper (P0-5)
  record_api.py              # records request/response pairs from a copy profile (P0-3)
```
All scripts run with `uv run python -W ignore scripts/rust_port/<script>.py` from the repo root.

Dependency direction: `types ← config ← db ← ml/media ← tasks ← server ← desktop`. `web` depends only on `types`.

### 3.3 Runtime model
- `tokio` multi-threaded runtime for HTTP.
- **Inference runs off the async runtime.** A dedicated `InferencePool` (std threads or `rayon` pool) owns the `ort::Session`s. Async code submits jobs over channels (`tokio::sync::oneshot`).
- **DB writes:** SQLite allows one writer. Keep an app-level `heavy_writer` mutex (see `app/concurrency.py`) for long batch writers. Use WAL mode and a busy timeout (copy the values from `database.py::_make_engine`).
- Background tasks are rows in `processingtask` plus in-memory progress state (`app/tasks/state.py`: `current_item`, `current_step`, `failure_count`, merge counters). Cancellation sets `status='cancelled'` in the DB, and workers poll it.

---

## 4. Crate selection

### 4.0 Pinned versions (P0-1, 2026-12-06)
Checked on crates.io on 2026-12-06. Resolution verified with `cargo generate-lockfile` for the backend+desktop set (744 packages) and the web set. Nothing has been compiled yet; build problems go into §14. Use these as `[workspace.dependencies]` in `rust/Cargo.toml` (P1-1).

| Group | Pins |
|---|---|
| Toolchain | Rust **1.99.1** stable (`rust-toolchain.toml`), edition **2024**, targets `x86_64-pc-windows-msvc` (dev box) + `wasm32-unknown-unknown` (install in P1-1). **Windows: MSVC toolset ≥ 14.40 (VS 2022 17.10+)**: the static ort prebuilts use the STL's vectorized algorithms (`__std_remove_1`, …) and don't link with older toolsets (F47). With an older toolset, build with `--features omoide-ml/load-dynamic` and set `ORT_DYLIB_PATH` to an ONNX Runtime ≥ 1.24 DLL (e.g. the Python venv's `onnxruntime-directml`: `.venv/Lib/site-packages/onnxruntime/capi/onnxruntime.dll`) |
| Frontend | `dioxus = "0.7.10"` (features `web`, `router`), `dioxus-cli` **0.7.11** (`cargo install dioxus-cli --locked --version 0.7.11`), `wasm-bindgen = "0.2.130"` (dx installs the matching wasm-bindgen-cli), `web-sys = "0.3.107"`, `gloo-net = "0.8.0"`, `chrono` with `wasmbind` |
| ONNX | `ort = "=2.0.0-rc.15"` (**release candidate**, no stable 2.x yet; pin exactly) → ONNX Runtime **1.31.0** (Python app: 1.27.0 / DirectML 1.24.4). Default features off; enable `ndarray`, `download-binaries`, `copy-dylibs`, `tls-native` (+ EP features per build: `directml` on Windows, `coreml` on macOS, `cuda`+`tensorrt` for GPU Docker) |
| ML / numeric | `tokenizers = "0.23.2"` (default-features off, `onig`), `ndarray = "0.17.2"`, `ndarray-npy = "0.11.0"`, `memmap2 = "0.9.12"`, `faer = "0.24.4"`, `nalgebra = "0.35.0"`, `rustdct = "0.7.1"`, `zip = "9.9.0"` (deflate only; InsightFace packs, added in P2-2) |
| DB | `sqlx = "0.9.1"` (default-features off: `sqlite`, `runtime-tokio`, `macros`, `migrate`, `json`, `chrono`), `libsqlite3-sys = "0.37"` with `bundled` (**must stay 0.37.x**: sqlx 0.9.1 requires `^0.37`), `sqlite-vec = "0.1.9"` (same as the Python pin; compiles its C source with `cc`, exposes `sqlite3_vec_init`) |
| HTTP | `axum = "0.8.9"` (+`multipart`), `tower-http = "0.7.1"` (`fs`, `cors`, `compression-br`, `trace`, `normalize-path`), `tokio = "1.54.1"`, `reqwest = "0.13.5"` (default-features off: `rustls`, `json`, `stream`) |
| Media | `turbojpeg = "1.5.1"` (libjpeg-turbo, scaled JPEG decode to match Pillow `draft()`; added in P0-5), `image = "0.25.10"`, `fast_image_resize = "6.2.0"`, `imageproc = "0.27.0"`, ~~`libheif-rs = "3.0.0"`~~ (dropped in P3-2), `rawler = "0.8.0"`, `kamadak-exif = "0.6.2"`, `little_exif = "0.6.23"`, `quick-xml = "0.42.0"` , `tar = "0.4.46"` + `lzma-rust2 = "0.15.8"` (`xz`; same version ort-sys already pulls in) for the ffmpeg `.tar.xz` download (P3-1) ; `libloading = "0.8.9"` (runtime libheif instead of `libheif-rs`, P3-2) |
| Config | `serde`, `serde_json`, **`serde_norway = "0.9.42"`** for YAML (`serde_yaml` is deprecated, `serde_yml` 0.0.x is unmaintained/unsound; serde_norway is a maintained drop-in fork) |
| Infra | `tracing = "0.1.44"`, `tracing-subscriber = "0.3.23"`, `tracing-appender = "0.2.5"`, `sha2 = "0.11.3"`, `chrono = "0.4.45"`, `thiserror = "2.0.21"`, `anyhow = "1.0.105"` |
| Desktop | `wry = "0.58.2"`, `tao = "0.38.0"`, `rfd = "0.18.0"`, `opener = "0.9.0"` |
| Test / build | `insta = "1.49.0"`, `approx = "0.7.0"`, `cargo-chef` **0.1.78** |

**ort prebuilt binaries** (`download-binaries`, from `ort-sys` `build/download/dist.tsv`), which decide the GPU strategy:
| Target | Prebuilt feature sets |
|---|---|
| x86_64-unknown-linux-gnu | none (CPU), `cuda13,tensorrt,nvrtx`, `migraphx`, `openvino`, `webgpu`, `nvrtx` |
| aarch64-unknown-linux-gnu | none (CPU), `cuda13,tensorrt,nvrtx` |
| x86_64-pc-windows-msvc | `directml`, `cuda13,tensorrt,nvrtx,directml`, `openvino`, `webgpu` |
| aarch64-apple-darwin | `coreml`, `coreml,webgpu` |
| **x86_64-apple-darwin (Intel Mac)** | **none**: requires a self-built ONNX Runtime or `load-dynamic` (§13 R10) |

CUDA prebuilts are **CUDA 13 only** (no CUDA 12); ROCm has no prebuilt.

### 4.1 Crate roles

| Purpose | Crate | Notes |
|---|---|---|
| HTTP | `axum`, `tower`, `tower-http` (`fs`, `cors`, `compression-br`, `trace`) | `ServeDir`/`ServeFile` support Range requests (video seeking) |
| Async | `tokio` (full) | |
| DB | `sqlx` (`sqlite`, `runtime-tokio`, `macros`, `migrate`, `json`, `chrono`) | Alternative: `rusqlite` + `deadpool-sqlite` if extension registration with sqlx is a problem. Record the choice in §14 |
| Vector search | `sqlite-vec` (Rust crate, statically compiled) | Register via `libsqlite3_sys::sqlite3_auto_extension(sqlite3_vec_init)` before opening the pool. **Removes all vec0 `.so/.dll/.dylib` loading code** |
| ONNX | `ort` (pyke, 2.x) | Features: `download-binaries` (CPU builds), `load-dynamic` (GPU builds), `cuda`, `tensorrt`, `directml`, `coreml`, `rocm` |
| Tensors | `ndarray`, `ndarray-npy`, `memmap2` | |
| Linear algebra | `faer` (SVD/PCA) or `nalgebra` (Umeyama 2×2 SVD); `linfa-reduction` optional | |
| Tokenizer | `tokenizers` (HF, Rust) | Same library the Python package wraps, so parity is exact |
| Images | `image`, `fast_image_resize`, `imageproc` | `fast_image_resize` is designed to match Pillow's convolution filters |
| HEIF | libheif **loaded at runtime** (`libloading`, `omoide-media::heif`; P3-2) | No build-time dependency. `OMOIDE_LIBHEIF_PATH` or the platform name (`libheif.dll`/`libheif.so.1`/`libheif.1.dylib`). Docker: `libheif1`; desktop: bundle `libheif.dll` + libde265 next to the binary. Dev box: pillow-heif's own DLL (`.venv/Lib/site-packages/libheif-*.dll`) |
| RAW | `rawler` | Only **embedded preview extraction** is needed (see `app/raw.py`) |
| EXIF | `kamadak-exif` (read), `little_exif` (write GPS) | Check `little_exif` write support per format; fall back to XMP sidecar |
| XMP | `quick-xml` | Port `app/xmp.py` 1:1 |
| DCT | `rustdct` | phash |
| Geocoding | own `omoide_ml::geocode` (vendored `rg_cities1000`, degree-space k-d tree) | The `reverse_geocoder` crate was dropped in P2-11: same dataset, but unit-sphere search differs from Python (§5.10, F72) |
| Config | `serde`, `serde_yaml` (or `serde_yml`), `serde_json`, `validator` optional | |
| Scheduling | `tokio::time::interval` (enough for the auto-scan job), `tokio-cron-scheduler` optional | |
| Logging | `tracing`, `tracing-subscriber`, `tracing-appender` | Same log path as now (memory `smol-environment-facts`) |
| Errors | `thiserror` (libs), `anyhow` (bins) | |
| HTTP client | `reqwest` (`rustls`) | Model downloads, GitHub release check |
| Hashing | `sha2` | RAM++ file verification |
| Frontend | `dioxus` (`web`, `router`), `dioxus-free-icons` or SVG icons, `web-sys`, `wasm-bindgen`, `gloo-net` or `reqwest` (wasm) | Pin one Dioxus version for the whole port |
| Desktop | `tao` + `wry` (or `dioxus-desktop` webview) | Point the webview at `http://127.0.0.1:<port>`. Folder picker via `rfd` |
| Testing | `insta` (snapshot), `approx`, `proptest` optional, `assert_cmd` | |

---

## 5. AI / ML components: detailed specifications

**Summary:** every inference model is already ONNX, so **no model needs replacing**. What has to be rebuilt is the pre- and post-processing code around the models (InsightFace glue, HDBSCAN extras, imagehash).

### 5.0 Model inventory and status

| ID | Model | Files | Python source | Rust status | Parity |
|---|---|---|---|---|---|
| M1 | OpenCLIP ViT-B-32 (`immich-app/ViT-B-32__laion2b-s34b-b79k`) | `visual/model.onnx`, `textual/model.onnx`, `config.json`, `visual/preprocess_cfg.json`, `textual/tokenizer.json`, `textual/tokenizer_config.json` | `app/clip_onnx.py` | ✅ | ✅ |
| M2 | OpenCLIP ViT-L-14 (`immich-app/ViT-L-14__laion2b-s32b-b82k`) | same | same | ✅ | ✅ |
| M3 | XLM-R Base ViT-B-32 (`immich-app/XLM-Roberta-Base-ViT-B-32__laion5b_s13b_b90k`), **default** | same | same | ✅ | ✅ |
| M4 | XLM-R Large ViT-H-14 (`immich-app/XLM-Roberta-Large-ViT-H-14__frozen_laion5b_s13b_b90k`) | same + **external weight files** (>2 GB) | same | ✅ | ✅ |
| M5 | SCRFD-10G detector (buffalo_l `det_10g.onnx`) | InsightFace pack zip | `app/processors/faces.py` + insightface pkg | ✅ | ✅ |
| M6 | SCRFD-500M detector (buffalo_s `det_500m.onnx`) | InsightFace pack zip | same | ✅ | ✅ |
| M7 | ArcFace R50 WebFace600K (buffalo_l `w600k_r50.onnx`) | InsightFace pack zip | same | ✅ | ✅ |
| M8 | RAM++ Swin-L 384 (`AX1Y2JP/recognize-anything-plus-model-ONNX@aa4ee9c6…`, `onnx/vision_model_fp16.onnx`) | + `tag_embeddings.npy`, `ram_tag_list.txt`, `ram_tag_list_threshold.txt`, `LICENSE` (SHA-256 pinned in `app/ram_models.py`) | `app/ram_onnx.py`, `app/ram_models.py` | ✅ | ✅ |
| A1 | HDBSCAN + PCA(64) | algorithm | `app/tasks/clustering_algorithms.py` | ⬜ | ⬜ |
| A2 | Chinese Whispers (k-NN graph) | algorithm | same | ⬜ | ⬜ |
| A3 | Person prototypes + matching | algorithm | `clustering_algorithms.py::compute_person_prototypes`, `face_matching.py` | ⬜ | ⬜ |
| A4 | pHash (image + video majority) | algorithm | `app/phash.py` | ⬜ | ⬜ |
| A5 | Blur score (CLAHE + Laplacian variance) | algorithm | `app/processors/blur.py` | ⬜ | ⬜ |
| A6 | Scene cut detection (keyframe histogram correlation) | algorithm | `app/frames.py` | ⬜ | ⬜ |
| A7 | Reverse geocoding | dataset | `app/tasks/organize.py::run_geocode_places` | ⬜ | ⬜ |
| A8 | Tag scoring, threshold fitting, hybrid RAM | algorithm | `app/tagging.py`, `tagging_service.py`, `tagging_features.py`, `tagging_presets.py` | ⬜ | ⬜ |

**License note (unchanged by the port):** the InsightFace buffalo_l/buffalo_s weights are licensed for non-commercial research only. Swapping the recognition model would break C4, so treat any change as a separate product decision.

### 5.1 ONNX session factory (`omoide-ml::session`)
Port `app/accelerators.py::resolve_onnx_providers` / `create_onnx_session`:
- If `prefer_gpu`, try execution providers in this order: **TensorRT** → CUDA → ROCm → MIGraphX → DirectML → CoreML, then CPU (Python: CUDA → ROCm → TensorRT → …; TensorRT moved first so it gets the nodes it supports, F76). Only add an EP when it's compiled in and available; one that fails to register (e.g. missing `libnvinfer`) is skipped with a warning.
- TensorRT: fp32, engine + timing cache in `<model dir>/tensorrt/` (prefix `<stem>_<profile hash>`; skipped with a warning when the dir isn't writable). Optimization profiles come from the graph inputs (`onnx_proto::graph_inputs`) and `SessionOptions` (`create_session_with`): a dynamic axis 0 defaults to batch 1, other dynamic axes need a range (SCRFD: `det_size`; RAM++ `label_embed`: 1 … all rows) or the model runs without TensorRT. CLIP exports have static shapes (batch 1).
- DirectML: `with_memory_pattern(false)` and `with_parallel_execution(false)` (sequential).
- If GPU session creation fails, log a warning, retry without TensorRT, then **fall back to a CPU session** (same as Python, plus the TensorRT step).
- Log `"Loaded <parent>/<file> with providers [...]"`.
- **Always load from a file path** (`commit_from_file`). Models above 2 GB (M4) keep their weights in external files next to `model.onnx`, which ONNX Runtime resolves relative to the model path.
- `ort` (load-dynamic builds) and CUDA: make sure `libonnxruntime*.so` and the CUDA/cuDNN libraries can be found (Docker GPU image §11.2).
- Expose `fn input_meta(&self) -> (name, shape, elem_type)` so callers can handle fixed batch size 1 and int32/int64 token inputs (see 5.2).

### 5.2 CLIP (M1–M4), `omoide-ml::clip`
Port `ClipEncoder` exactly:

**Model download** (`ensure_model_files`):
- Target directory: `<models_dir>/clip/<hf_repo.split('/')[-1]>`. If `.complete` exists there, skip everything.
- List the files via `GET https://huggingface.co/api/models/<repo>` → `siblings[].rfilename`. Keep paths whose first segment is `visual` or `textual` and that contain **none** of the segments `rknpu`, `armnn`, `fp16`. Add the `REQUIRED_FILES` (§5.0 M1).
- Download the missing files from `https://huggingface.co/<repo>/resolve/main/<path>` with 8 in parallel, writing `*.part` and then renaming. Touch `.complete` at the end.

**Config:**
- `embed_dim` from `config.json` → embedding size (ViT-B-32: 512; ViT-L-14: 768; XLM-R-Base-B-32: 512; XLM-R-Large-H-14: 1024, *verify against config.json*).
- `visual/preprocess_cfg.json`: `size[0]`, `interpolation` (`bicubic`|`bilinear`|`nearest`, default bicubic), `mean[3]`, `std[3]`.
- `text_cfg.context_length` (default 77). `is_hf_text = "hf_tokenizer_name" in text_cfg` (true for XLM-R models).

**Image preprocessing** (must match Pillow):
1. Convert to RGB (the input arrives already decoded and EXIF-oriented by the caller, same as Python).
2. Resize so the **shortest side** = `size`: if `w <= h` → `(size, int(size*h/w))`, else `(int(size*w/h), size)`. `int()` truncates.
3. Resample with Pillow BICUBIC **with antialias** (Pillow widens the filter support when downscaling). *Implemented (P2-1) as `omoide_ml::pillow`, a bit-exact port of Pillow's `ImagingResample` (22-bit fixed point, horizontal pass first) instead of `fast_image_resize`; the preprocess tensors are identical to Python's.*
4. Center crop: `left = round((new_w - size)/2)`, `top = round((new_h - size)/2)`. Python `round` rounds half to even, so use `f64::round_ties_even`.
5. Convert to CHW float32, `/255`, then `(x - mean)/std`.

**Text preprocessing:**
1. `html.unescape` twice, then collapse whitespace: `" ".join(text.split())`. *Implemented (P2-1) as an exact port of CPython's `html.unescape` (`clip::text`, entity tables generated by `scripts/rust_port/gen_html_entities.py`): no-semicolon prefixes, invalid charrefs and Python's `str.split` whitespace set (incl. U+001C–U+001F) differ from `html-escape`.*
2. If **not** `is_hf_text`, lowercase.
3. `Tokenizer::from_file(textual/tokenizer.json)`, truncation `max_length=context_length`, padding to fixed length `context_length` with `pad_id` = `token_to_id(tokenizer_config.pad_token)` if `is_hf_text` and `pad_token` is a string, else `0`. The pad token string is `pad_token` or `""`.
4. Token IDs as `int32`; cast to `int64` if the model input type is `tensor(int64)`.

**Inference:** if the model input's batch dimension is fixed at 1 and the batch is larger than 1, run the items one at a time and concatenate. Output → L2-normalize each row (`max(norm, 1e-12)`).

**API (as implemented):** `encode_pixels(&Array4<f32>)`, `encode_images(&[RgbImage])`, `encode_texts(&[&str])`, `preprocess(&RgbImage) -> Array3<f32>`, `clean_texts`, `tokenize`; `get_clip_encoder(hf_repo, models_dir, prefer_gpu)` / `reset_clip_encoder()` (blocking; call from a worker thread). Keep one global encoder behind `RwLock<Option<Arc<ClipEncoder>>>`, with a `reset()` that runs when the configured model changes (`config/__init__.py` calls `reset_clip_encoder`). Prewarm it in the background at startup (`main.py::_prewarm_clip`).

**Photo frame loading (`frames.py::load_photo_scene`), the input of CLIP, faces, RAM and blur. Must match exactly (found in P0-5):**
1. `open_image(path)` (RAW → embedded preview, HEIF via pillow-heif, else Pillow).
2. Target = `processing_size()` of the **oriented** size: longest side capped at `PROCESSING_MAX_DIM = 1280`, scale `1280/longest`. *Copy the rounding from `processing_size`.*
3. **JPEG DCT-domain downscaling:** `image.draft("RGB", (max(ceil(w/2), target_w'), max(ceil(h/2), target_h')))` in **stored** orientation (axes swapped for orientations 5–8). Pillow/libjpeg picks the largest `scale_denom ∈ {1,2,4,8}` that still covers the requested size, so large JPEGs decode at **1/2 scale** (never smaller than half). The Rust decoder must do the same libjpeg scaled decode, because a full decode followed by a resize gives different pixels and shifts blur scores by a few percent. Use **libjpeg-turbo via the `turbojpeg` crate** (scaling factors) for JPEG, not `image`'s pure-Rust decoder. `draft` is a no-op for non-JPEG formats.
4. `ImageOps.exif_transpose`, then `.convert("RGB")`.
5. `gray = decoded.convert("L")` at **decode resolution** (Pillow luma, integer ITU-R 601-2), used by the blur processor for photos.
6. `rgb`: if its size ≠ target → `cv2.resize(..., INTER_AREA)`.
- Reference frames are dumped losslessly to `fixtures/out/frames/<id>.png`, so each model can be checked independently of decoding. A separate frame-parity test compares Rust-decoded frames against them (target: mean abs diff ≤ 0.5, max ≤ 8 on 8-bit values; record the actual numbers).

**Embedding extractor processor** (`processors/embedding_extractor.py`, order 10): batch with `processors.embedding_batch_size` (16). Images write `media_embeddings(media_id, embedding)`; videos write per-scene `scene_embeddings(scene_id, media_id, embedding)`. Set `Media.embeddings_created = true`.

### 5.3 Faces (M5–M7), `omoide-ml::faces`
*Implemented in P2-2/P2-3 (`omoide_ml::{cv, faces, onnx_proto}`) against **insightface 2.1** (the installed version; the plan was written from 0.7, F55), opencv-python 4.11 and scikit-image 0.26. Download: `faces::ensure_pack` (`<models_dir>/models/<pack>`, zip from the GitHub `model-zoo` release, F59). Only `det_10g`/`det_500m` and `w600k_r50` are loaded (F57).*

This replaces the `insightface` Python package. Reference the insightface sources `model_zoo/scrfd.py`, `model_zoo/arcface_onnx.py`, `utils/face_align.py`, and `app/face_analysis.py`, and keep Omoide's own logic from `app/processors/faces.py`.

**Model download:** InsightFace keeps model packs at `<models_dir>/models/<pack>/` (*verify* the exact root: `FaceAnalysis(root=models_dir)` → `<root>/models/<name>`). It downloads `buffalo_l.zip` / `buffalo_s.zip` from the InsightFace GitHub releases (`https://github.com/deepinsight/insightface/releases/download/v0.7/<pack>.zip`, *verify the URL in insightface `utils/storage.py`*) and extracts it. Only `det_10g.onnx` and `w600k_r50.onnx` (buffalo_l) and `det_500m.onnx` (buffalo_s) are used. The landmark and genderage models are not loaded (`allowed_modules=["detection","recognition"]`).

**Frame input:** Omoide hands over RGB frames, already downscaled to `PROCESSING_MAX_DIM = 1280` (`app/frames.py`), and converts them to **BGR** before calling InsightFace. InsightFace's `blobFromImage(swapRB=True)` swaps back to RGB, so the net tensor input is **RGB**. In Rust, feed RGB directly and skip both swaps.

**SCRFD detection** (`det_size=(640,640)`, `det_thresh = face_recognition_min_confidence` (0.5), `nms_thresh = 0.4`):
1. `im_ratio = h/w`, `model_ratio = 640/640 = 1`. If `im_ratio > 1`: `new_h = 640, new_w = int(640/im_ratio)`; else `new_w = 640, new_h = int(640*im_ratio)`. `det_scale = new_h / h`.
2. Resize with `cv2.resize` default **INTER_LINEAR** (no antialias) to `(new_w, new_h)`, then paste top-left into a zero 640×640×3 canvas. *OpenCV switches to INTER_AREA when both scales are exactly 2 (1280×960 frames, F56); `cv::resize_linear` ports both paths bit-exactly.*
3. Blob: `(pixel - 127.5) / 128.0`, NCHW, RGB.
4. Outputs (`fmc = 3`, strides `[8, 16, 32]`, `num_anchors = 2`, `use_kps = true`): `net_outs[idx]` = scores, `net_outs[idx+3]` = bbox distances (×stride), `net_outs[idx+6]` = kps distances (×stride). **Map outputs by order, as the Python does**, and assert there are 9 outputs.
5. Anchor centres per stride: `H = 640/stride`, `W = 640/stride`. Grid of `(x*stride, y*stride)` in row-major order over (y, x), each repeated `num_anchors` times **consecutively** (`np.stack([anchor_centers]*2, axis=1).reshape(-1,2)`).
6. Keep entries with `score >= det_thresh`. `distance2bbox`: `x1 = cx - d0, y1 = cy - d1, x2 = cx + d2, y2 = cy + d3`. kps: `(cx + d[2i], cy + d[2i+1])` for i in 0..5.
7. Concatenate across strides, divide boxes and kps by `det_scale`, sort by score descending, then NMS with **+1 pixel area convention**: `area = (x2-x1+1)*(y2-y1+1)`, `w = max(0, xx2-xx1+1)`; drop where `IoU > 0.4`. `max_num = 0`, so there's no top-k cut.
8. Output per face: `bbox[4]` (float), `kps[5][2]`, `det_score`.

**Alignment (`norm_crop`, image_size 112):**
- ArcFace template (112×112):
  ```
  [[38.2946, 51.6963], [73.5318, 51.5014], [56.0252, 71.7366],
   [41.5493, 92.3655], [70.7299, 92.2041]]
  ```
  For image_size 112 the ratio is 1.0 and diff_x is 0.
- Estimate the similarity transform (scale + rotation + translation) from kps to the template with **Umeyama**, as skimage `SimilarityTransform.estimate` does. Take the 2×3 matrix.
- Warp with `cv2.warpAffine(img, M, (112,112), borderValue=0)`: **bilinear**, constant 0 border. *Implemented as a bit-exact port of OpenCV's fixed-point path (`cv::warp_affine`: 1/1024 coordinates, 1/32 interpolation table, 15-bit weights); the only remaining differences come from the float32 Umeyama SVD (F60).*

**ArcFace recognition (`w600k_r50`):**
- `input_mean`/`input_std`: insightface's `ArcFaceONNX` checks whether the graph begins with `Sub`/`Mul` nodes. If it does, mean = 0 and std = 1, otherwise mean = std = 127.5. **Replicated** by `onnx_proto::first_node_names` (a minimal protobuf walk that seeks past the initializers). w600k_r50: 127.5/127.5 (verified against the fixtures).
- Blob: `(pixel - mean)/std`, RGB, NCHW, 1×3×112×112. Output: 512-d, **not normalized**.
- **Flip test-time augmentation (Omoide-specific):** `embedding = feat(aligned) + feat(horizontally flipped aligned)`. Run **one face per call**, because some exports fail on batches under DirectML.
- Then L2-normalize before storing (`faces.py` normalizes `f.embedding`).

**Omoide logic around detection** (`FaceProcessor`, order 20):
- `_analyze(rgb)`: detect, then embed with flip-TTA.
- **Padded retry:** when no faces are found, or any face covers more than `PADDED_RETRY_AREA_FRACTION = 0.3` of the frame, pad by `PADDED_RETRY_PAD_PCT = 0.3` on each side with constant `(114,114,114)`, re-detect, shift boxes and kps back by `(pad_x, pad_y)`, and merge with `_merge_faces` (add faces whose IoU with every existing face is ≤ 0.45; this IoU has no +1).
- `_estimate_frontality(kps)`: project the nose onto the eye line, `t = ((nose-le)·(re-le))/|re-le|²`, frontality = `clip(1 - 2|t-0.5|, 0, 1)`. `denom <= 1e-6` → 0.0.
- `_parse_faces`: skip `det_score < min_confidence`. Crop with 20% margin (`_crop_with_margin`, clamped). Skip when `crop_w*crop_h < face_recognition_min_face_pixels`. Optional sharpness filter: Laplacian variance (`CV_64F`, no CLAHE) on the grayscale crop `< face_sharpness_min_variance` → skip.
- Face thumbnail: PIL `thumbnail((320, -1), LANCZOS)`, saved as JPEG at `get_thumb_folder(...) / f"{stem}_ins_{i}_{ts}.jpg"` (copy the quality setting from `faces.py`).
- Stored `Face.bbox` is `[x, y, w, h]` (ints). Also store `det_score`, `frontality`, and `timestamp` (seconds, video only).
- Videos: at most `face_detection_max_video_frames` (15) frames, sampled evenly across scenes.
- Re-runs: dedupe against existing faces where IoU > `rerun_face_iou_dedupe_threshold` (0.70). `reset_for_media` deletes orphan faces (`person_id IS NULL`), their `face_embeddings` rows, and their thumbnails, then reselects profile faces (`persons.py::auto_select_profile_face`).
- Detector choice: `face_detection_model` = `buffalo_l` (det_10g) or `buffalo_s` (det_500m). **Recognition is always buffalo_l's w600k_r50.**
- Keep the model loaded between runs (`unload()` does nothing).

### 5.4 RAM++ (M8), `omoide-ml::ram`
- **Download and verify** (`app/ram_models.py`): repo `AX1Y2JP/recognize-anything-plus-model-ONNX`, revision `aa4ee9c6e449e9dd8b20580a938d24b38dd5fcfb`. Files, sizes, and SHA-256 hashes are in `REQUIRED_FILES`; copy them exactly. URL `https://huggingface.co/<repo>/resolve/<rev>/<file>`, 60 s timeout. Directory `<models_dir>/ram/recognize-anything-plus-model-ONNX`. A marker JSON `{"revision", "files"}` is written atomically. Background preparation with a status endpoint (`GET /api/config/ram-model` → `ram_model_status`: `ready`/`downloading`/`missing`/`error`, *copy the exact shape*). `tagging.ram_model_path` can override the location.
- **Load:** tags = lines of `ram_tag_list.txt`, lowercased with `casefold`. Thresholds = `ram_tag_list_threshold.txt` (float32 per line). Embeddings = `tag_embeddings.npy` **memory-mapped** (read the npy header and `memmap2` the data; `ndarray-npy` can parse the header). If 2-D and `len % n_tags == 0`, reshape to `(n_tags, k, d)`. Assert the three counts agree.
- `label_input_rank` = rank of the `label_embed` input. If it's 2, flatten the selected embeddings to `(-1, d)`.
- *Implemented in P2-5 (`omoide_ml::ram`, `ram::models`): marker format shared with Python (a cache verified by either side is trusted by the other), per-read 60 s timeout like `urlopen(timeout=60)`, status maps with Python's key order, `memmap2` + `ndarray-npy` view of the embeddings, Python `casefold`/`splitlines`.*
- **Predict:** RGB → resize to 384×384 with Pillow **BILINEAR** (with antialias; `omoide_ml::pillow`, exact) → `/255` CHW `[1,3,384,384]`, **no mean/std normalization**. Inputs `pixel_values`, `label_embed`; output `tag_scores[0]`. Assert the length matches and every value is finite.
- `signature = f"ram++:{file_name}:{file_size}"`. It's stored in `TaggingFeature.ram_model`, so keep the format.

### 5.5 Tagging (A8), `omoide-ml::tagging` + `omoide-tasks::auto_tagging`
Port `app/tagging.py`, `tagging_service.py`, `tagging_features.py`, and `tagging_presets.py` (threshold presets, 65 lines: copy them as Rust `phf` maps or static arrays).
- `TAG_DESCRIPTIONS` table: copy verbatim. `tag_descriptions(tag, overrides)`: a custom override (cleaned by `sanitize_custom_tag_list`) wins; else the table entry; else split on `\s+/\s+`.
- `build_tag_vector_map`: for each description, three prompts: `d`, `"a photo of {d}"`, `"a photograph showing {d}"`. Encode, take the mean per tag, L2-normalize.
- `aggregate_tag_scores`: `max over views/scenes of (tag_matrix @ vectors.T)`. With no vectors, every score is -1.
- `fit_tag_threshold(scores, labels, default, target_precision=0.9, min_examples=4)`: copy exactly. Candidates are `values[0]-1e-5` plus the midpoints of the sorted unique values. Choose the highest `(recall, precision)` with precision ≥ target, using strict `>` for predictions.
- `TagDetector`: signature `"{recipe}:prompts-v2"` where `recipe = f"{model_name}:views-v1:{photo_views}"`. Threshold precedence: default `similarity_threshold` → preset (unless the user has custom descriptions) → `calibrated_thresholds[signature]` → learned from feedback (`learn_from_feedback`).
- `make_tag_views(image, mode)`: `center` gives the image only. `full`, or an aspect ratio < 1.05, gives the image padded to 448 with `ImageOps.pad` (BICUBIC; pad colour = the 1×1 resize of the image). `multi` gives `[full, image]`, plus left/top and right/bottom square crops when the aspect ratio is ≥ 1.25.
- Hybrid backend (`tagging.backend == "hybrid"`): RAM scores for **images only** (`media.duration is None`), cached in `TaggingFeature.ram_scores` (JSON) under `ram_model == signature`. Per-tag aliases map onto the RAM label set. The RAM threshold comes from `RAM_THRESHOLDS[signature]`, then calibrated thresholds, then learned thresholds.
- `TaggingFeature` rows store the tag-view vectors (`vectors` blob, `dimension`, `recipe`, `source_mtime_ns`, `source_size`), separate from the search embedding.
- `apply_tag_predictions`: writes `MediaTagLink(auto_score, auto_source)` and respects `MediaTagFeedback`, where explicit rejections are never re-added. *Read `tagging_service.py::apply_tag_predictions` fully when implementing.*
- The existing Python tests `tests/test_tagging.py` and `tests/test_tag_detection.py` must be ported as Rust unit tests with the same assertions.
- **Done in P2-6 (pure core):** `omoide_ml::tagging` has everything above that needs no database: vocabulary/descriptions, presets (generated static arrays in `tagging/presets.rs`), threshold fitting/calibration, `make_tag_views`, `TagDetector` (`new`, `learn_thresholds`/`learn_ram_thresholds` from feedback rows passed in, `predict_vectors`, `ram_label_union`, `apply_ram`). Text encoding goes through the `TextEncoder` trait. **Left for P3:** loading feedback rows, the `TaggingFeature` cache (vectors and RAM scores), stored-embedding lookup for center mode (F63), and `apply_tag_predictions`.

### 5.6 Clustering (A1–A3), `omoide-ml::cluster`
Reference: `app/tasks/clustering_algorithms.py`, `person_clustering.py`, `face_matching.py`, `person_merging.py`, and the config presets in `config/schema.py` (`FaceClusteringPreset`; the preset dict values at around lines 440–520 override the field defaults, so copy the presets verbatim).

**HDBSCAN path (`_cluster_embeddings_hdbscan`):**
1. L2-normalize the rows (a zero norm becomes 1).
2. PCA to `n_components = min(64, n, d)`. Skip it if `d <= n_components`. Use sklearn semantics: centre the data, SVD, project onto the top components. **Corrected in P2-9:** sklearn 1.9's `"auto"` picks `covariance_eigh` for `n >= 10·d` (≥ 5120 faces), `full` for `k >= 0.8·min(n, d)` (≤ 80 faces), and **`randomized`** in between. The randomized result depends on the `random_state=42` start matrix, and the real-face clusters depend on it: exact PCA gives only ARI 0.950 against the shipped labels (F69). `cluster::pca::sklearn_pca` therefore replicates numpy's `RandomState(42).normal` (MT19937 + legacy polar Gaussian, cast to float32) and the range-finder subspace. Its output is within 1.8e-5 of Python's on `real_faces`.
3. Parameters: `min_cluster_size = clip(hdbscan_min_cluster_size, max(2, person_min_face_count), n)`, `min_samples = clip(hdbscan_min_samples, 1, n)`, then `min_samples = min(min_samples, min_cluster_size)`.
4. Up to 3 attempts. Each one runs HDBSCAN (euclidean, `cluster_selection_method` = `eom`|`leaf`, `cluster_selection_epsilon`), demotes members with `probability < hdbscan_min_membership_probability` to noise, and scores the attempt. **In every shipped build the score is the fallback `mean(prob[non-noise]) - noise_ratio` (or -1 with no clusters):** the code tries DBCV (`relative_validity_`) first, but hdbscan needs pandas for it and Omoide doesn't depend on pandas, so it always raises and the `except` takes the fallback (found in P0-5; fixtures record `relative_validity: null`). Keep the best-scoring attempt. Relax (halve both parameters, minimum 2/1) when `cluster_count == 0`, or `(cluster_count <= 1 and noise > 0.85 and n >= 3*min_faces)`, or `noise >= 0.95`, and only while `min_cluster_size > min_faces_required`.

**HDBSCAN implementation (our own module, ~600–800 lines; follow the `hdbscan` Python library's semantics, not sklearn's):**
- Core distances = distance to the `min_samples`-th nearest neighbour. **Verified in P2-9:** 64-d input runs `_hdbscan_prims_kdtree`, which queries `k = min_samples + 1` with the point itself at rank 0. So the core distance is the `min_samples`-th *other* point (in the 0-based list including self, index `min_samples`).
- Mutual reachability = `max(core_a, core_b, d(a,b))`.
- MST: Prim's on the dense mutual-reachability graph, O(n²) in memory-light form. With `cluster_batch_size = 15000` and dimension 64 this costs about 225M distance evaluations per batch. Parallelize with rayon; a Borůvka k-d tree is optional later.
- Single-linkage tree → condensed tree (`min_cluster_size`) → stability (λ = 1/distance) → selection: **EOM** with `cluster_selection_epsilon` (merge clusters whose λ-birth is below 1/ε, as in the `hdbscan` library's `epsilon_search`), or **leaf**. `allow_single_cluster = false` (library default).
- Labels (noise = -1). **Probabilities:** per point `min(λ_point, λ_max_cluster) / λ_max_cluster` (hdbscan `get_probabilities`).
- **Done in P2-9 (`omoide_ml::cluster::hdbscan`):** brute-force core distances and Prim's with the library's exact comparison order, parallelized with `std::thread::scope`; `label`, `condense_tree`, `compute_stability`, EOM with the `cdef float subtree_stability` rounding, leaf, `epsilon_search`/`traverse_upwards`, nearest-selected-ancestor labelling, probabilities. On Python's own input, labels and probabilities are **identical** for `synthetic_{200,2000,10000}`. On `real_faces`, ARI is 0.98891 (noise 42.60 % vs 42.19 %). This is exactly what Python gives with a stable edge sort (F70).
- **relative_validity_:** not needed for parity (see step 4: it never runs in Python). Port only the fallback score. `gen_min_span_tree=True` has no effect on labels. If DBCV scoring is wanted later, that's an optimization-phase change (it would alter which attempt wins).
- Reference crates `hdbscan` (tom-whitehead) and `petal-clustering` are useful for structure, but neither provides probabilities and DBCV with these semantics.

**Chinese Whispers path (`_cluster_embeddings_chinese_whispers`):** brute-force cosine k-NN (`cw_k_neighbors`, 10), edges where similarity ≥ `cw_threshold`, `cw_iterations` label propagation rounds, then trim members below `cw_min_member_similarity` to the centroid. Use plain adjacency lists (no networkx/petgraph needed).
- **When each algorithm is used (found in P0-5):** `_cluster_embeddings` picks **Chinese Whispers when `settings.general.is_binary`** (the frozen desktop build) and **HDBSCAN otherwise** (Docker/dev). The Rust port replicates this: the `omoide-desktop` binary uses CW, `omoide-server` uses HDBSCAN (an `is_binary`-equivalent flag set by the desktop entry point).
- **RNG:** each iteration shuffles the node order with `np.random.default_rng(42)` (numpy PCG64 + `Generator.shuffle`). Labels are visited in networkx insertion order; ties in `max(label_scores)` go to the first label inserted; final labels are numbered by iterating a Python `set`. **Done in P2-10:** `cluster::rng` replicates `SeedSequence` → PCG64 → list shuffle exactly (checked against numpy streams). `cluster::cw` replicates the networkx adjacency order, float32 similarities against the float32-cast threshold, float32 label sums and the first-max rule. The result on `real_faces` is **ARI 1.0** (813 clusters, same noise). Label *numbering* (CPython `set` order) is not replicated.
- `cw_mutual_nn` (default `True`, read via `getattr`, not in the schema): only mutual k-NN pairs become edges.

**`_trim_clusters_by_centroid_similarity`**, **`group_faces_by_cluster`**, **`run_clustering`** (dispatch on algorithm/preset): port 1:1.

**Seeds:** only faces with `det_score >= cluster_seed_min_det_score` (0.55) and `frontality >= cluster_seed_min_frontality` (0.25) seed clusters. The other faces are matched afterwards (*verify in `person_clustering.py`*).

**Prototypes (`compute_person_prototypes`, k = `person_matching_max_prototypes`, 3):** normalized centroid, then farthest-point seeding (pick the vector with the lowest maximum similarity to the existing centres), then 4 rounds of spherical k-means (argmax assignment, mean, normalize). Copy exactly. **Done in P2-10:** `cluster::prototypes::compute_person_prototypes` gives min cosine 1.000000 over 51 persons. `match_chunk`, `matching_threshold`, `prototype_count` and `pool_video_tracks` cover the scoring core of matching. Against `scripts/rust_port/dump_matching_fixture.py` (numpy, no `app` import), all 1453 faces get identical assignments (682 matched).

**Matching (`_match_unassigned_to_existing`):** pool video tracks (`_pool_video_tracks`), score faces in chunks of 512 against the person prototype matrix, best person by max prototype cosine. Accept when `best ≥ existing_person_cosine_threshold` (0.62; when it's ≤ 0 or > 1, fall back to `person_merge_percent_similarity/100`) **and** `best - second_best ≥ existing_person_min_cosine_margin` (0.05). Check for cancellation every `matching_cancel_check_every` chunks.

**Merging (`person_merging.py`)**, **relationships (`relationships.py`: co-appearance counts into `person_relationship`)**, and **`persons.py`** (profile face auto-select, appearance counts, `PersonMediaLink` maintenance): port 1:1.

**Distances in vec0:** `face_embeddings` and `person_embeddings` use L2 distance on normalized vectors. `vectors.distance_to_similarity(d) = clamp((1 - d²/2)*100, 0, 100)` rounded to 2 decimals. `person_cluster_max_l2_radius` (1.04) is in L2 space.

### 5.7 pHash (A4), `omoide-ml::phash`
**Image (must be bit-identical, C5):** `imagehash.phash(img, hash_size=8, highfreq_factor=4)`:
1. `img.convert("L")`. Pillow's luma uses ITU-R 601-2 in **integer** arithmetic: `L = (R*19595 + G*38470 + B*7471 + 0x8000) >> 16`. Implement it exactly. Palette/alpha images go through Pillow's convert rules: RGBA drops alpha (no compositing). *Verify on fixtures with PNG alpha.*
2. Resize to 32×32 with Pillow **LANCZOS** (antialias, support 3), using `fast_image_resize` Lanczos3 on a single `U8` channel. Watch the rounding/clamping to u8.
3. `scipy.fftpack.dct(dct(pixels, axis=0), axis=1)`: unnormalized DCT-II on float64. `rustdct` DCT2 differs by a constant scale, which doesn't change a median comparison.
4. `low = dct[:8,:8]`, `med = median(low)` (numpy median of 64 values = mean of the two middle values), `bits = low > med`.
5. String: imagehash `_binary_array_to_hex`: flatten row-major, read as a binary number, print as **16-char zero-padded lowercase hex**.
- Input: `open_image(path)` (`app/raw.py`): RAW files use their embedded preview, everything else is opened as-is with **no EXIF transpose**. HEIF goes through the pillow-heif opener.
- **Done in P2-7:** `omoide_ml::phash` (`pillow_convert_l`, `phash_gray`, `phash_image`, hex/Hamming, `majority_hash`, `video_sample_timestamps`) and `Resample::Lanczos` in the Pillow resize port. The DCT uses the even/odd split so flat images hash like FFTPACK (F64). Hash math is exact on all 147 fixture images. With the `image` crate decoder, every non-JPEG file (RGB/RGBA/P/I;16 PNG, GIF) matches end to end. JPEGs need libjpeg-turbo, because `image`'s decoder is ±1–2 off and changes 4 of 138 hashes by 2 bits. `turbojpeg` (libjpeg-turbo 3.1.0) decodes all 138 bit-identically to Pillow (F65), so P3-2 must use it for the phash path too.

**Video (`_generate_video_perceptual_hash`):** 8 samples at `linspace(0, max(duration - 1/max(fps,1), 0), n, endpoint=False)`. Python seeks with `cv2.VideoCapture` (`CAP_PROP_POS_MSEC`). In Rust, use `ffmpeg -ss <t> -i <file> -frames:v 1 -f rawvideo -pix_fmt rgb24`. The seek semantics differ, so **video hashes may differ slightly**. Accept Hamming distance ≤ 2 and document it in §14. Combine with a per-bit majority vote (`mean >= 0.5`).
- **Done in P3-4:** `omoide_media::video::{video_perceptual_hash, video_sample_hashes}`. OpenCV's `POS_MSEC` seek lands on frame `trunc(t·fps + 0.5)` (checked against cv2 4.11); Rust seeks ffmpeg to half a frame before that frame's timestamp, grabs all samples in one process as lossless PPM, and falls back to the first frames like Python. Fixture videos: 40/40 sample hashes and 5/5 video hashes **identical** (no Hamming slack needed).

**Duplicate grouping** (`app/processors/duplicates.py`): Hamming threshold (default 4), union-find groups, `DuplicateIgnore` pairs, master selection by `duplicate_auto_keep_rule` (BIGGEST/SMALLEST/HIGHEST_RES/LOWEST_RES/NEWEST/OLDEST, ties broken by id), `duplicate_auto_handling` (KEEP/REMOVE/BLACKLIST/DELETE; DELETE respects read-only media directories). Port 1:1.

### 5.8 Blur score (A5), `omoide-ml::blur`
`_laplacian_score(arr)` (processor order 5):
1. If `max(h,w) > 512`: resize to `(int(w*s), int(h*s))` with **INTER_AREA** (box averaging for downscaling; implement or use `fast_image_resize` `ResizeAlg::Convolution(Box)` and check parity).
2. RGB → gray (OpenCV `COLOR_RGB2GRAY`: `0.299R + 0.587G + 0.114B`, fixed-point rounding, **not** the same as Pillow's L).
3. **CLAHE** with `clipLimit = 2.0`, `tileGridSize = (8,8)`, implemented as OpenCV does: per-tile 256-bin histogram, clip limit `= max(1, clipLimit * tileArea / 256)`, redistribute the excess evenly (with the residual step), build the CDF LUT scaled `255/tileArea`, and **bilinear interpolation between tile LUTs**. When the image size isn't divisible by 8, OpenCV pads with BORDER_REFLECT_101. Copy that.
4. Laplacian `CV_32F`, ksize 1 → kernel `[[0,1,0],[1,-4,1],[0,1,0]]`, border `BORDER_REFLECT_101`. Return the population **variance** of all pixels.
- Stored in `Media.laplacian_score`; the Blurry review page thresholds on it. Tolerance: relative difference ≤ 1%.
- **Done in P2-8:** `cv::{resize_area, cvt_rgb2gray, clahe, laplacian, np_var_f32, np_var_f64}` and `blur::{laplacian_score, sample_indices, median_score, task_score}`. Corrections to the notes above: `COLOR_RGB2GRAY` on 8-bit uses the **15-bit** coefficients `9798/19235/3735` (F68). CLAHE pads a full extra tile column/row when only the other axis is uneven. `.var()` is numpy's float32 pairwise sum, not a plain mean of squares. Exact on the fixtures: 146 of 147 RGB frames bit-equal, the last one differs by 1e-16 relative (JSON round trip); all 8 gray planes bit-equal.
- **`compute_blur_scores` task (`app/tasks/blur.py`) is a different metric:** it prefers the thumbnail, decodes JPEGs with `draft("L", (512, 512))`, converts to `L`, resizes with Pillow BILINEAR and takes the Laplacian variance **without CLAHE** (F67). It is ported as `blur::task_score`; decoding belongs to P3-2, the task to P3-9.

### 5.9 Scene detection (A6), `omoide-media::video`
Port `app/frames.py`:
- `_SCENE_MIN_LEN_FRAMES = 500`, `_SCENE_MIN_USEFUL_SCENES = 3`, `_SCENE_HIST_MIN_CORRELATION = 0.8`, `_KEYFRAME_SAMPLE_SIZE = (160, 90)`.
- Frame count and fps: Python uses `cv2.VideoCapture` properties. Rust uses `ffprobe -show_streams`: `nb_frames` (fall back to `duration * avg_frame_rate`) and `avg_frame_rate`/`r_frame_rate`. If total frames < 3 × 500, return no scenes.
- **Keyframe pass:** `ffmpeg -hide_banner -nostats -loglevel info -skip_frame nokey -discard nokey -an -sn -dn -i <f> -vf scale=160:90,showinfo -fps_mode passthrough -pix_fmt gray -f rawvideo -`. Read 14,400-byte frames from stdout and send stderr to a temp file. Parse `pts_time:\s*(-?[\d.]+)` from stderr. Kill after `120 + duration` seconds. Unusable when the exit code ≠ 0 or the frame count ≠ the timestamp count. Too sparse when there are fewer than 2 timestamps or `median(diff(ts)) > (500/fps)/2`. In both cases fall back.
- Histogram: 256 bins of luma, **L2-normalized** (`cv2.normalize` default `NORM_L2`, alpha 1). Correlation = OpenCV `HISTCMP_CORREL` (Pearson correlation of the two histograms).
- Cut when `corr <= 0.8` and `t - last_cut >= 500/fps`. Scenes are `[0, cut1, …, max(duration, ts[-1])]`.
- **Full-decode fallback** (PySceneDetect `HistogramDetector(threshold=0.2, min_scene_len=500)` with `frame_skip = video.scene_detection_frame_skip`): implement the same histogram rule over every `(frame_skip+1)`-th decoded frame, piped from ffmpeg (`-vf select` or decode all and drop). *PySceneDetect's HistogramDetector works on the YUV Y channel with 256 bins and `threshold` maps to correlation `1 - threshold`. Verify against the library source.*
- `split_video`: if `auto_scene_detection` is on and there are ≥ 3 scenes (after `_limit_scene_results` against `max_frames_per_video` = 30), take frames by scene, else by evenly sampled frames (`_split_by_frames`). Scene thumbnails go into `Scene.thumbnail_path`. Port `_split_by_scenes`, `_split_by_frames`, `_limit_scene_results`, `load_photo_scene`, and `PhotoScene` 1:1.
- **Done in P3-4** (`omoide_media::video`). Corrections to the notes above:
  - Frame count/fps follow OpenCV's FFmpeg backend, not `avg_frame_rate`: fps = `av_guess_frame_rate` (`r_frame_rate`, unless `avg < 70` and `r > 210`); count = stream `nb_frames`, else `floor(format duration · fps + 0.5)` (`container_info`, `video_frame_info`).
  - Scene bounds are PySceneDetect `FrameTimecode`s: keyframe seconds become frames with `round(s·fps)` (half to even), so `39.9333` stays frame 1198.
  - Full-decode fallback: `-vf select=not(mod(n\,k))` + `-c:v ppm` pipe, luma with OpenCV's `BGR2YUV` fixed point (`4899/9617/1868 >> 14`), detector state copied from the library, except that frame 0 is the reference (F85 fixed); the last scene ends at the decoded frame count, read from ffmpeg's `-loglevel verbose` summary (`N frames decoded`).
  - `_limit_scene_results` defaults are `max_total=50`, `min_total=3`, one scene per 5 s (not `max_frames_per_video`); indices use Python's half-to-even `round`.
  - Frame extraction (`extract_frames_at`): batches of ≤ 16 inputs over ≤ 4 ffmpeg processes, JPEG `-q:v 2` decoded with libjpeg-turbo like `cv2.imdecode`, one-by-one MJPEG retries, scene thumbnail = INTER_AREA to 360 px wide + JPEG q95 4:2:0 (`scene_thumbnail_jpeg`). Where thumbnails are stored is the caller's (`SaveThumb`, P3-3 `get_thumb_folder`).
  - Parity (`tools/parity/tests/video.rs`, new generator `dump_video_fixtures.py`): frame info, keyframe scenes, full-decode scenes (`frame_skip` 0 and 2), `detect_video_scenes` and `split_video` bounds identical on all 5 videos; `_split_by_frames` 122/122 frames bit-identical and 122/122 thumbnails **byte-identical**.

### 5.10 Reverse geocoding (A7)
`run_geocode_places`: batch `(lat, lon)` → `rg.search(coords, mode=1)` → `ExifData.city = name or "Unknown"` and `ExifData.country = cc` (the code, no country-name mapping; verified in P2-11). **Done in P2-11:** Python's `reverse_geocoder` 1.5.1 runs a `cKDTree` on raw degrees, so `geodetic_in_ecef` is dead code (F72). The Rust crate `reverse_geocoder` 4.1.1 ships the identical CSV but searches on the unit sphere, which disagrees on 8 of 566 real photo coordinates (16 country codes on the full fixture). The crate is therefore dropped. `omoide_ml::geocode` embeds the same CSV (`crates/omoide-ml/data/rg_cities1000.zip`, 2.2 MB, GeoNames CC BY 4.0) and runs an exact degree-space k-d tree, ties to the lowest row. The 734 fixture coordinates match **100 %** (name, admin1/2, cc, matched coordinates).

### 5.11 Events (non-ML, but algorithmic)
`run_build_events`: sort media by taken date (`ExifData.timestamp`, falling back to `created_at`; *verify*), start a new event when the gap exceeds `event_gap_hours` (6.0), drop events with fewer than `event_min_media` (3) items, and preserve custom titles when `preserve_renamed_on_rebuild`. The title comes from the most common city and country (`_event_title`).

---

## 6. Database (`omoide-db`)

### 6.1 Tables (from `app/models.py`; table names are SQLModel defaults, i.e. lowercase class names, except `person_relationship`)
| Table | Columns (type, constraints) |
|---|---|
| `timelineevent` | id PK, title idx, description?, event_date DATE, recurrence?, person_id FK→person idx |
| `mediataglink` | (media_id FK, tag_id FK idx) PK, auto_score REAL?, auto_source TEXT? |
| `mediatagfeedback` | (media_id, tag_id idx) PK, accepted BOOL, updated_at DATETIME |
| `taggingfeature` | media_id PK FK, recipe, source_mtime_ns INT, source_size INT, dimension INT, vectors BLOB, ram_model?, ram_scores JSON? |
| `personmedialink` | (person_id, media_id idx) PK, created_at |
| `blacklist` | id PK, path UNIQUE idx |
| `persontaglink` | (person_id, tag_id idx) PK |
| `tag` | id PK, name UNIQUE idx |
| `face` | id PK, media_id FK idx, person_id FK? idx, thumbnail_path?, bbox JSON `[x,y,w,h]`, timestamp REAL?, det_score REAL?, frontality REAL? |
| `media` | id PK, path UNIQUE, filename idx, thumbnail_path?, size INT, duration REAL?, width?, height?, views idx, inserted_at idx, created_at idx, faces_extracted idx, embeddings_created idx, ran_auto_tagging, extracted_scenes, missing_since? idx, missing_confirmed idx, processing_error?, is_favorite, rating?, label?, title?, description?, xmp_state JSON?, derived_from_id? idx, phash? idx, laplacian_score? idx |
| `scene` | id PK, media_id FK idx, start_time, end_time, thumbnail_path?, description? |
| `person` | id PK, name?, age?, gender?, views idx, is_favorite, profile_face_id FK→face? idx, appearance_count idx |
| `processingtask` | id TEXT (uuid4) PK, task_type, status ENUM(pending,running,cancelled,completed,failed) idx, total, processed, created_at, started_at?, finished_at? |
| `exifdata` | id PK, media_id FK idx, make idx, model idx, timestamp idx, iso idx, exposure_time, aperture, focal_length REAL, lat idx, lon idx, location_set_manually, extracted, city idx, country idx |
| `duplicategroup` | id PK, created_at |
| `duplicateignore` | (media_id_a, media_id_b idx) PK, created_at |
| `duplicatemedia` | (group_id, media_id idx) PK |
| `person_relationship` | (person_a_id, person_b_id idx) PK, coappearance_count idx, last_media_id FK?, updated_at |
| `album` | id PK, name idx, description?, created_at, cover_media_id FK? |
| `albummedialink` | (album_id, media_id idx) PK, created_at |
| `event` | id PK, title?, title_is_custom, start_at idx, end_at idx, media_count, cover_media_id FK? |
| `eventmedialink` | (event_id, media_id idx) PK |
| `alembic_version` | version_num |

Extra indexes come from migrations `a3b4c5d6e7f8_add_face_media_id_index` and `c5d6e7f8a9b0_add_link_table_reverse_indexes`. **The authoritative DDL is generated** (P0-4): `docs/rust-port/schema/baseline.sql` (65 objects: tables + indexes, no vec0, no `alembic_version`) and `alembic_head_full.sql` (90 objects incl. vec0 virtual and shadow tables). Regenerate with `scripts/rust_port/dump_baseline_schema.py` whenever a Python migration is added before cutover.

**Schema drift in real DBs (found in P0-4):** a copy of the default profile DB (`alembic_version = c5d6e7f8a9b0`, two revisions behind) differs from fresh head as expected for the missing migrations (no `mediatagfeedback`/`taggingfeature`, missing columns). It **also** has `person_relationship` with **no column DEFAULTs and no `ON DELETE CASCADE`**, while a migrated head DB has `DEFAULT '0'`, `DEFAULT CURRENT_TIMESTAMP` and cascades. So older tables were created by `SQLModel.metadata.create_all`, not by migrations. A copy of the Full profile DB (at head) matched fresh head with 0 differences. **Rules for the Rust code:** (1) always write every column explicitly, never rely on SQL `DEFAULT`s; (2) never rely on `ON DELETE CASCADE`: delete dependent rows explicitly, as the Python code does; (3) validate the schema at startup by column presence (`PRAGMA table_info`), not by comparing DDL text.

**Value encodings (SQLAlchemy defaults; match them exactly):** DATETIME as ISO text `YYYY-MM-DD HH:MM:SS.ffffff` (no `T`, naive local time; some columns use `utcnow`). BOOL as 0/1. JSON as text. Enum as text value. Write the same formats so Python and Rust can read each other's rows during the transition. Use `chrono::NaiveDateTime` with custom sqlx encode/decode.

### 6.2 vec0 virtual tables (created at runtime, `database.py::ensure_vec_tables`)
```sql
CREATE VIRTUAL TABLE IF NOT EXISTS media_embeddings  USING vec0(media_id integer primary key, embedding float[{clip_dim}]);
CREATE VIRTUAL TABLE IF NOT EXISTS face_embeddings   USING vec0(face_id integer primary key, person_id integer, embedding float[512]);
CREATE VIRTUAL TABLE IF NOT EXISTS person_embeddings USING vec0(person_id integer, embedding float[512]);
CREATE VIRTUAL TABLE IF NOT EXISTS scene_embeddings  USING vec0(scene_id integer primary key, media_id integer, embedding float[{clip_dim}]);
```
- Blob = raw little-endian f32 (`vector_to_blob`). `vector_from_stored` also accepts JSON text and lists. Keep that tolerance when reading.
- KNN: `WHERE embedding MATCH ? AND k = ?` (*copy the exact queries from `api/search.py`, `face_matching.py`, `clustering_queries.py`*). vec0 can't combine distance conditions, so the Python code breaks ties by `media_id` in application code (`search.py` lines 365, 528). Keep that.
- Changing the CLIP model changes `clip_dim`. Check what Python does on a model switch (recreate tables and re-embed) in `config/__init__.py` and copy it.
- **DDL origin differs (P1-4):** in a fresh Python DB, `media/face/person_embeddings` come from the initial Alembic migration (`07e41014ba49`, different whitespace, dimension = the CLIP setting at migration time) and `ensure_vec_tables` is then a no-op. Rust creates them with `ensure_vec_tables`' exact statements. Functionally identical; never compare DDL text.
- sqlite-vec version: Python pins `0.1.9`. Use the same or a compatible version of the Rust crate; the on-disk vec0 format must match. **Verify that a Rust build can read a Python-written DB** (P1-5).

### 6.3 Migrations (implemented in P1-5, `omoide-db::migrations`)
- **All 18 Alembic revisions are ported** as Rust functions (`REVISIONS`, oldest first), with SQLAlchemy's exact SQLite DDL text and the inspector checks of the conditional Python migrations (column/index/table presence). No sqlx migrations, no `_sqlx_migrations` table: **`alembic_version` stays the only version record**, written exactly like Alembic (`CREATE TABLE alembic_version …`, `INSERT` for the first revision, `UPDATE … WHERE alembic_version.version_num = <prev>` afterwards). Python and Rust can therefore open each other's databases.
- `run_migrations(pool, clip_dim)` = `alembic upgrade head`; `run_migrations_to(pool, rev, clip_dim)` = `alembic upgrade <rev>`. The initial revision creates `media/face/person_embeddings` with its own vec0 text and the configured CLIP dimension (like Python).
- `prepare_database(pool, clip_dim)` = Python's startup: migrate (an error is logged and startup continues, like `run_migrations` in `database.py`), then `ensure_vec_tables`. Call it in the server process at startup (replaces `alembic upgrade head` in the Docker CMD).
- Unknown revision in `alembic_version` (DB written by a newer Omoide): reported, nothing migrated, startup continues.
- Each revision runs in its own transaction (F23).
- **Verified:** fresh DB → `sqlite_master` byte-identical to `docs/rust-port/schema/alembic_head_full.sql` (incl. vec0 + shadow tables); upgrade from each of the 18 revisions (with seeded rows) → identical schema, `remove_broken_status` and the `mediatagfeedback` backfill behave like Python; a copy of the real dev DB (revision `c5d6e7f8a9b0`, with drift) upgraded by Rust equals the copy upgraded by Python in schema text and every row; KNN results on the Python-written DB identical (R6 closed). `baseline.sql` remains a generated reference only.
- When a Python migration is added before cutover: port it as a new `REVISIONS` entry, regenerate `docs/rust-port/schema/` and the migration fixtures (`dump_migration_fixtures.py`).

### 6.4 Access layer
- One repository module per aggregate (`media`, `person`, `face`, `tag`, `album`, `event`, `task`, `duplicates`, `search`). SQL is written by hand. Use `sqlx::query_as!` only for static queries; filter-heavy listing endpoints use `sqlx::QueryBuilder`.
- **Started in P3-6:** `omoide-db::repo::{media, tasks, exif, scenes, embeddings, faces, persons}` (async functions over one `SqliteConnection`; values written like SQLAlchemy: `YYYY-MM-DD HH:MM:SS.ffffff`, 0/1, compact JSON; dynamic SQL through `AssertSqlSafe`). `media::delete_record` is `app/records.py::delete_record` (returns the files to unlink after commit); `persons::auto_select_profile_face` (F105).
- **Cursor pagination:** port `app/pagination.py` exactly, including the cursor encoding format (the frontend sends cursors back opaquely, but contract tests compare them).

---

## 7. Library mapping (backend, non-ML)

| Python | Used for | Rust |
|---|---|---|
| fastapi, uvicorn, python-multipart | HTTP, uploads (search by image) | axum (+ `axum::extract::Multipart`), tower-http |
| sqlmodel, sqlalchemy, alembic | ORM, migrations | sqlx + migrations (§6) |
| sqlite-vec | vector index | `sqlite-vec` crate (static) |
| apscheduler | auto-scan interval job | tokio interval task, re-armed when the config changes |
| pydantic | settings + schemas | serde (+ `#[serde(default)]` everywhere so partial YAML works) |
| ffmpeg-python | ffmpeg command builder | `tokio::process::Command` / `std::process::Command` (port `app/ffmpeg.py`, `subprocess_helpers.py`: hide the console window on Windows with `CREATE_NO_WINDOW`) |
| opencv-python | resize, cvtColor, Laplacian, CLAHE, calcHist/compareHist, warpAffine, copyMakeBorder, **VideoCapture** | pure Rust (`image`, `fast_image_resize`, `imageproc`, own code). Replace VideoCapture with ffprobe/ffmpeg |
| pillow | decode, EXIF transpose, resize, JPEG save | `image` (+ `kamadak-exif` orientation), `fast_image_resize`. JPEG encoding with `image::codecs::jpeg` or `mozjpeg`; match the quality settings |
| pillow-heif | HEIC/HEIF decode | libheif via `libloading` (`omoide-media::heif`) |
| rawpy | RAW embedded preview | `rawler` |
| piexif | EXIF read/write | `kamadak-exif` / `little_exif` |
| imagehash | phash | own code (§5.7) |
| scenedetect | scene cuts | own code (§5.9) |
| hdbscan, scikit-learn, networkx | clustering | own code (§5.6) + `faer` |
| insightface | face pipeline | own code (§5.3) + `ort` |
| onnxruntime(-directml/-gpu) | inference | `ort` |
| tokenizers | CLIP text | `tokenizers` |
| reverse-geocoder | places | own code (§5.10) + vendored dataset |
| python-dateutil | date parsing (EXIF, filenames) | `chrono` + own parsers (port the patterns in `media_files.py`/`exif.py`) |
| pyyaml | config | serde_yaml |
| pywebview, pyside6, qtpy | desktop shell | tao + wry, `rfd` (folder picker, `GET /api/config/pick-directory`) |
| pyinstaller | packaging | `cargo build --release` + `cargo-packager` / `cargo-bundle` (desktop) |

---

## 8. Backend (`omoide-server`, `omoide-tasks`, `omoide-media`, `omoide-config`)

### 8.1 Config (`omoide-config`)
- Sections and fields from `app/config/schema.py`: `general`, `scan`, `ai`, `tagging`, `face_recognition`, `duplicates`, `events`, `video`, `processors`. Copy every field, default, and constraint (`ge`/`le`).
- Special cases:
  - `ai.clip_model` is serialized as the model **name** (`xlm-roberta-base-ViT-B-32`, …). Parsing is case-insensitive. Only the retired `convnext_base_w` falls back to `xlm-roberta-base-ViT-B-32` (with a warning); any other unknown name is a validation error (verified in P1-2).
  - `face_recognition.preset` (verified in P1-2): if the key is **present** and not `custom`, the preset's values **overwrite** the explicit fields. If the key is **absent**, the preset is inferred from the values (`math.isclose`, rel/abs 1e-4; NORMAL's radius is the int `1` and compares exactly); no match gives `custom`. The field defaults infer `custom`, not `loose`. Because a saved file always contains the key, an inferred preset can snap near-matching values to the exact preset values on the next load (Python does the same).
  - Paths: `general.data_dir` = active profile (`get_user_data_path()`); derived `database_dir` (`<data>/database`), `omoide_dir` (`<data>/.omoide`), `thumb_dir` (`<omoide_dir>/thumbnails`), `models_dir` (Docker `<omoide_dir>/models`, desktop shared `<config>/models`), `database_url` (Python's SQLAlchemy URL string, reported verbatim by `GET /api/config`), `static_dir` (default `dist/assets` cwd-relative, `/app/static` in Docker, `<bundle>/dist` frozen). Never saved: `data_dir static_dir is_binary is_docker` plus the computed ones (`_sanitize_for_save`).
  - Validation is pydantic **lax mode** (bools from `yes/on/1/…`, ints from `"15"`/`15.0`/bools, floats from strings/bools; strings stay strict). Validators: RAW suffixes always appended to `IMAGE_SUFFIXES`; `calibrated_thresholds` finite in [-1, 1] with keys stripped+lowercased; ranges `similarity_threshold` 0–1, `target_precision` 0.5–1, `rerun_face_iou_dedupe_threshold` 0–1; a section that is `null` or not a mapping is an error; unknown keys are ignored (and so dropped on the next save). `media_dirs` accepts strings or `{path|dir|value, read_only}` dicts with Python truthiness (`read_only: 'false'` is **true**), items without a path are skipped. Paths are normalized like `pathlib` (`C:/a/` → `C:` on Windows).
  - Runtime adjustments on every validation (`model_post_init`): outside Docker `presentation_mode` is forced off; in Docker `media_dirs` is forced to `[/app/media]`; profile dirs are created and legacy `<data>/.omoide/models/*` moved into the shared models dir.
  - `media_dirs: [{path, read_only}]`, `resolved_media_dirs()`, `ReadOnlyMediaError`, `MediaPathNotMountedError`.
  - `IS_DOCKER` env → `general.is_docker`. Presentation mode is enabled through the Docker environment as `OMOIDE_GENERAL__PRESENTATION_MODE=true` (generic override, see below).
  - Profiles (`config/profiles.py`): list/add/create/remove/switch plus a health check. Switching changes the active data directory **at runtime**: close the pool, reload settings, reset the CLIP encoder and processors, re-arm the scheduler.
- **Environment variables (inventory from P0-6):**
  - **Generic overrides** (`config/__init__.py::_apply_env_overrides`): any `OMOIDE_<SECTION>__<KEY>=value` overrides `config.yaml` (`__` separates nesting levels, names are lowercased, values coerced by `_coerce_env_value` based on the current value's type, e.g. bools/ints/floats/comma lists). Examples in `omoide.env.example`: `OMOIDE_GENERAL__PRESENTATION_MODE`, `OMOIDE_SCAN__VIDEO_SUFFIXES=.mp4,.mov,…`, `OMOIDE_AI__CLIP_MODEL`, `OMOIDE_FACE_RECOGNITION__PRESET`. Port `_coerce_env_value` exactly (ported and fixture-tested in P1-2). Overridden values **are** written back: the first start seeds `config.yaml` with them, and `POST /api/config` saves whatever the UI sends, which includes the overridden values it got from `GET`. Path segments are lowercased, so `OMOIDE_SCAN__VIDEO_SUFFIXES` (documented in `omoide.env.example`) never matched the uppercase `VIDEO_SUFFIXES` field and is silently ignored; Rust keeps that behavior. On Windows, Python's `os.environ` uppercases names, so lowercase `omoide_*` variables also count there.
  - Specific: `IS_DOCKER` (truthy: 1/true/yes/on; fixes the data dir to `/app/data`, models in `<data>/.omoide/models`), `APPDATA` (Windows) / `XDG_CONFIG_HOME` (Linux, and macOS before `~/Library/Application Support`) → config dir `<base>/omoide` (bootstrap.yaml, default profile, **desktop models dir `<config>/models`**), `OMOIDE_VERSION` (app version), `OMOIDE_GPU_BUILD` / `OMOIDE_FFMPEG_VARIANT` (ffmpeg variant selection in `ffmpeg.py`), `FFMPEG_PATH`, `DOMAIN` (added to the CORS origins along with `http://localhost:5173`), `CUSTOM_TAGS` (comma list appended to the auto-tagger tags), `WINDIR` (explorer path for open-folder), `PATH` (ffmpeg bin prepended).
  - Obsolete in Rust: `SQLITE_VEC_PATH` (static linking), `QT_API`, `QTWEBENGINE_CHROMIUM_FLAGS`, `OMOIDE_WEBVIEW_GUI`, `OMOIDE_USE_BUNDLED_WEBVIEW2`, `OMOIDE_WEBVIEW_DISABLE_GPU` (pywebview/Qt). The desktop shell may keep an equivalent of `OMOIDE_WEBVIEW_DISABLE_GPU` if WebView2 needs it.
  - Docker compose level (`.env.template`): `PORT`, `HOST_MEDIA_DIR`, `HOST_DATA_DIR`, `ENV_FILE`.
- Write back: `POST /api/config/` persists to `config.yaml` (C6). Hot reload: `POST /api/config/reload`.

### 8.2 Tasks and pipeline (`omoide-tasks`)
- **Ported (P3-6):** `omoide-tasks::{session, state, concurrency, processor, registry, media_processing, processors}`. Tasks run synchronously on a blocking thread and drive the async repositories through the runtime handle (`Session`: one pooled connection in autocommit, `tx` for Python's `safe_commit` units, `fresh` for the cancellation check; F109). The registry is a `Mutex` taken after the heavy-write lock. `processing_conditions` reproduces `_media_processing_conditions`; prefetch = 2 threads ahead; `_get_or_extract_scenes` maps decode errors to Python's three outcomes (delete on not found, `Unrecognized image format…`, `Failed to extract frames: {type}: {msg}`[:500]). Processors: exif (0), blur (5), embedding_extractor (10), faces (20), auto_tagger (30). **Ported (P3-7):** `scan` (`run_scan`, `process_file`, `walk_candidates`; per-file work on `process_workers()` = 2–8 threads, DB writes on the task thread), `maintenance::clean_missing_files`, `pipeline` (`run_cleanup_and_chain`, `run_scan_and_chain`, `run_media_processing_and_chain`; clustering and conversion plug in through `Followups` with P3-8/P3-9), `sidecars` (`import_sidecar`/`sync_sidecar`/`link_derivatives` against the DB). **Ported (P3-8):** `person_clustering` (`run_person_clustering` with batches of quality faces, `cluster_labels` (CW when `is_binary`, else HDBSCAN), radius trim and profile choice, `merge_similar_persons`, `load_prototypes`/`match_unassigned_to_existing`/`match_remaining_single_faces`, `rebuild_person_relationships`; `cluster_persons` is the chain's `Followups::cluster_persons`), `omoide-db::repo::clustering` (the queries) and `repo::persons` (`rebuild_person_embedding`, `remove_person`, `merge_person_into`, `recalculate_appearance_counts`, `set_face_embedding_person`, `compute_person_centroid`). **Ported (P3-9):** `duplicates` (`run_duplicate_detection`: `generate_hashes` with imagehash's hex parsing, groups by hash and Hamming threshold, auto handling keep/remove/blacklist/delete), `blur_scores` (`compute_blur_scores`, thumbnail first, `draft("L")` decode), `organize` (`run_build_events` with carried custom titles, `run_geocode_places`), `conversion` (`run_convert_media`, `run_convert_unplayable_videos`; `convert_videos` is the chain's `Followups::convert_videos`), `backfill` (`run_backfill_face_quality`, `run_backfill_face_timestamps`), `export` (`run_person_media_export`); queries in `omoide-db::repo::{duplicates, events}`. All return `Result<(), TaskError>`; the scheduler/API (P3-10/P4) wraps them like `cluster_persons` (a crash marks the task failed).
- `trait MediaProcessor { name(); order(); load_model(); unload(); process(media, scenes) -> Result<bool>; get_results(media_id); pending_condition() -> Option<SqlFragment>; reset_for_media(media); handles_empty_scenes() -> bool }`.
- Registry (`processor_registry.py`): enable each processor by its `processors.*_active` flag and sort by `order`: exif (0), blur (5), embedding_extractor (10), faces (20; also needs `general.enable_people`, *verify*), auto_tagger (30; needs `tagging.auto_tagging`).
- Chains (`pipeline.py`): `cleanup → scan → process_media → (auto cluster if scan.auto_cluster_on_scan) …`. Each step creates a new `processingtask` row.
- `media_processing.py`: batches of `processors.media_batch_size` (125). Per media: snapshot, scenes (`_get_or_extract_scenes`), apply processors in order, record failures (`processing_error`, failure count), poll for cancellation. Port in full, including the `_media_processing_conditions` SQL.
- Task types and endpoints (§8.3): `process_media`, `cluster_persons`, `scan`, `find_duplicates`, `clean_missing_files`, `compute_blur_scores`, `build_events`, `geocode_places`, `run_processor/{name}`, `run_processors_for_media`, `convert_videos`, `backfill_face_timestamps`, `backfill_face_quality`, `auto_tagging` (*verify*), `export`, `organize`.
- Startup: mark stale `running` tasks as failed or cancelled (`_cleanup_tasks_on_startup`). Shutdown: the same (`_cleanup_tasks_on_shutdown`).
- Scheduler: when `scan.auto_scan` is on, run cleanup+scan every `scan_interval_minutes`. Respect `file_settle_seconds`, `auto_cleanup_grace_hours`, and `auto_cleanup_without_review`. **It must also run in presentation mode** (C10), because internal tasks don't go through the HTTP guard.
- Scan (`tasks/scan.py`): walk `media_dirs`, skip blacklisted paths, detect new, changed, and missing files (`missing_since`), honour the settle time, extract metadata via `media_files.py` (ffprobe for video), and create thumbnails unless `skip_thumbnails_on_scan`.

### 8.3 API route inventory (port status)
All routes are under the prefixes shown. *Copy the request params and response models from `app/schemas/*` and the route functions.* Mark each row ✅ when it's implemented **and** passes the contract test.

| Prefix | Method & path | Python source | Rust | Contract |
|---|---|---|---|---|
| `/api` | GET `/media/{media_id}/processors/{processor_name}` · POST `/media/{media_id}/converter` | api/processors.py | ⬜ | ⬜ |
| `/api/media` | GET `/` · `/favorites` · `/images` · `/videos` · `/locations` | media/listing.py | ⬜ | ⬜ |
| `/api/media` | GET `/folders` | media/folders.py | ⬜ | ⬜ |
| `/api/media` | GET `/missing-geo` · `/missing-geo/folders` | media/geotagging.py | ⬜ | ⬜ |
| `/api/media` | GET `/{id}` · DELETE `/{id}` · DELETE `/{id}/file` · GET `/{id}/get-similar` · PATCH `/{id}/geolocation` · PATCH `/{id}/favorite` · POST `/{id}/xmp` | media/core.py | ⬜ | ⬜ |
| `/api/media` | GET `/{id}/converted` · GET `/{id}/stream` (Range) | media/playback.py | ⬜ | ⬜ |
| `/api/media` | GET `/{id}/scenes` · GET `/{id}/scenes.vtt` · POST `/{id}/scenes` · DELETE `/{id}/scenes/{scene_id}` | media/scenes.py | ⬜ | ⬜ |
| `/api/media` | POST `/{id}/open-file` · `/open-folder` · `/open-tinge` (desktop only) | media/desktop.py | ⬜ | ⬜ |
| `/api/person` | GET `/` · GET `/{id}` · PATCH `/{id}` · PATCH `/{id}/favorite` · POST `/{id}/profile_face/auto` · POST `/bulk-delete` · DELETE `/{id}` | person/core.py | ⬜ | ⬜ |
| `/api/person` | GET `/{id}/faces` · GET `/{id}/media-appearances` · GET `/{id}/suggest-faces` · POST `/{id}/media` · POST `/{id}/export-media` · POST `/{id}/media/{media_id}/detach` | person/appearances.py | ⬜ | ⬜ |
| `/api/person` | POST `/merge` · POST `/{id}/merge-multiple` · GET `/{id}/similarities` · POST `/{id}/merge-similar` | person/merging.py | ⬜ | ⬜ |
| `/api/person` | GET `/{id}/relationships` | person/relationships.py | ⬜ | ⬜ |
| `/api/person` | GET `/{id}/timeline` · POST `/{id}/events` · PUT/DELETE `/{id}/events/{event_id}` | person/timeline.py | ⬜ | ⬜ |
| `/api/tasks` | POST `/process_media` `/cluster_persons` `/scan` `/find_duplicates` `/clean_missing_files` `/compute_blur_scores` `/build_events` `/geocode_places` `/run_processor/{name}` `/run_processors_for_media` `/convert_videos` `/backfill_face_timestamps` `/backfill_face_quality` `/{id}/cancel` · GET `/active` `/completed` `/{id}/failures` `/{id}` | api/tasks.py | ⬜ | ⬜ |
| `/api/faces` | POST `/assign` · POST `/detach` · DELETE `/` · GET `/orphans` · POST `/create_person` | api/face.py | ⬜ | ⬜ |
| `/api/tags` | GET `/` · GET `/{id}` · POST `/` · DELETE `/{id}` · POST/DELETE `/media/{media_id}/{tag_id}` · POST/DELETE `/person/{person_id}/{tag_id}` | api/tags.py | ⬜ | ⬜ |
| `/api/search` | POST `/by-image` (read-only in presentation mode) · GET `/combined` · `/scenes` · `/person` · `/tags` | api/search.py | ⬜ | ⬜ |
| `/api/blur` | GET `` · POST `/resolve` | api/blur.py | ⬜ | ⬜ |
| `/api/duplicates` | GET `` · GET `/stats` · POST `/resolve` | api/duplicates.py | ⬜ | ⬜ |
| `/api/config` | GET `/` · POST `/` · GET `/pick-directory` · GET `/profile-health` · GET `/profiles` · GET `/ram-model` · POST `/profiles/add` `/profiles/create` `/profiles/remove` `/profiles/switch` · POST `/reload` | api/config.py | ⬜ | ⬜ |
| `/api/missing` | GET `/` · POST `/confirm` · POST `/reset` | api/missing.py | ⬜ | ⬜ |
| `/api/nopersons` | GET `` · POST `/resolve` | api/nopersons.py | ⬜ | ⬜ |
| `/api/untagged` | GET `` · POST `/resolve` | api/untagged.py | ⬜ | ⬜ |
| `/api/shortvideos` | GET `` · POST `/resolve` | api/shortvideos.py | ⬜ | ⬜ |
| `/api/lowresolution` | GET `` · POST `/resolve` | api/lowresolution.py | ⬜ | ⬜ |
| `/api/noexifdate` | GET `` · POST `/resolve` | api/noexifdate.py | ⬜ | ⬜ |
| `/api/broken` | GET `` · POST `/resolve` · POST `/retry` | api/broken.py | ⬜ | ⬜ |
| `/api/memories` | GET `` · GET `/highlights` · GET `/highlights/years` | api/memories.py | ⬜ | ⬜ |
| `/api/stats` | GET `` · GET `/cameras` | api/stats.py | ⬜ | ⬜ |
| `/api/albums` | GET `` · POST `` · GET/PATCH/DELETE `/{id}` · GET/POST/DELETE `/{id}/media` | api/albums.py | ⬜ | ⬜ |
| `/api/events` | GET `` · GET/PATCH `/{id}` · GET `/{id}/media` · POST `/{id}/convert-to-album` | api/events.py | ⬜ | ⬜ |
| `/api/places` | GET `` · GET `/media` | api/places.py | ⬜ | ⬜ |
| root | GET `/api/version/update` (GitHub release check, cached `update_check_cache_minutes`) | main.py, services/releases.py | ⬜ | ⬜ |
| root | GET `/thumbnails/{path}` (path-traversal check, `Accept-Ranges`) | main.py | ⬜ | ⬜ |
| root | GET `/originals/{path}` (resolves against media_dirs; converts unsupported images to JPEG on the fly; *read main.py ~430–515*) | main.py | ⬜ | ⬜ |
| root | GET `/{path}` SPA fallback + runtimeConfig injection, `Cache-Control: no-cache` | main.py | ⬜ | ⬜ |

Notes:
- Route **order** matters wherever FastAPI matches the first route registered (e.g. `/api/media/folders` before `/{media_id}`). axum's matching is static-first, so check conflicts like `/favorites` against `/{id}`.
- Trailing slashes: FastAPI routes are registered both with and without them (`""` vs `"/"`). Keep both, as the frontend may call either. Use the `tower-http` `NormalizePath` layer or register both.
- Error shape: FastAPI `HTTPException` → `{"detail": "..."}` with the status code. Validation errors → 422 `{"detail":[...]}`. The frontend may parse `detail`, so keep the shape.
- CORS: copy the `CORSMiddleware` configuration from `main.py`.
- Presentation guard (C10): an axum middleware rejects non-GET/HEAD/OPTIONS with 403 `{"detail":"Not allowed in presentation mode."}` unless the route is on a read-only allowlist. `ensure_writable()` is also called in helpers and task launchers.

### 8.4 SPA runtime config (C12)
Injected before `</head>`: `<script>window.runtimeConfig = {...};</script>` with these string values:
`VITE_API_PRESENTATION_MODE`, `VITE_API_ENABLE_PEOPLE`, `VITE_API_MEME_MODE`, `VIDEO_CONVERT_ON_THE_FLY`, `VITE_API_EVENTS_ENABLED` (`"true"`/`"false"`), `PERSON_RELATIONSHIP_MAX_NODES` (number as a string), `APP_VERSION`. Dioxus reads them with `web_sys::window().get("runtimeConfig")` at boot. Keep the names, so either frontend works with either backend during the transition.

### 8.5 Media layer (`omoide-media`)
- `ffmpeg.rs`: find ffmpeg (`general.ffmpeg_path`, bundled, then PATH; `ensure_ffmpeg_available`). Probe JSON (`_ffprobe_json`). Hardware encoders (`get_ffmpeg_accel_config`: test-encode with h264_nvenc/cuda, h264_qsv/qsv, h264_videotoolbox, h264_amf/d3d11va using `color=c=black:s=16x16:d=0.1` and an 8 s timeout). ✅ P3-1: `omoide-media::ffmpeg` (`ensure_ffmpeg_available(custom_path, data_dir)`, `which`, `ffprobe_binary`), `probe::ffprobe_json`, `accel::get_ffmpeg_accel_config(prefer_gpu, || ffmpeg)`, `process::run_silent` (no console window, timeout kill).
- `decode.rs` (✅ P3-2, with `heif.rs` and `frames.rs::load_photo_scene`): `open_image` (RAW preview: LibRaw's embedded JPEG via `embedded_jpeg` for TIFF-based RAW, opened as an already-loaded JPEG (no `draft`, F102), rawler otherwise; HEIF, everything else via `image`; **JPEG via `turbojpeg` with DCT scaling** to replicate Pillow `draft()`, see §5.2 "Photo frame loading"). EXIF orientation applied where Python calls `ImageOps.exif_transpose` (thumbnails, processing frames) and **not** for phash.
- `video.rs` (✅ P3-4): frame count/fps with OpenCV's rules, keyframe + full-decode scene detection, `split_video`/`_split_by_frames` frame extraction with scene thumbnails (stored through `SaveThumb`), video phash frames (§5.7, §5.9).
- `thumbnails.rs` (✅ P3-3): `get_thumb_folder` (numbered folders of `thumb_dir_folder_size`, cached per base like `_thumb_folder_cache`; non-numeric folders ignored, F89), `to_posix_str`/`relative_thumb_path`, photo thumbnails (`prepare_photo_thumbnail`: Pillow `thumbnail((360, -1))` per Pillow mode, i.e. NEAREST for `P`/`1`, premultiplied `RGBa`/`La`, CMYK resized before conversion, `I;16` 16-bit resampling; `reduce()` + box resample from `reducing_gap=2.0`; no upscaling, F90), `encode_thumbnail_jpeg` (Pillow defaults: q75 4:2:0 + source JPEG `COM`), `save_thumbnail_image`, `generate_thumbnail` (ffmpeg frame at 1 s/0 s for videos, re-decode for photos, Python's error texts), `save_scene_thumbnail` (the `SaveThumb` store, `scenes/<n>/<id>_frame_<i>.jpg`). Face thumbnails use `get_thumb_folder(.../faces)` in P2-4. The Pillow resize port (`omoide_ml::pillow`) gained `resize_u8_box`, `reduce_u8`, `resize_u16_box` and the accumulated NEAREST of `ImagingScaleAffine`.
- `exif.rs` (✅ P3-5): `processors/exif.py` and `media_files._read_exif_datetime` as pure functions. Images: kamadak-exif with Pillow's `getexif()` semantics (`read_image_exif`, `ImageExif::record`/`datetime_text`, `image_exif_record`: ASCII joined like Pillow, `IFDRational` `n/0` → NaN, Exif IFD over IFD0, `_to_decimal` with exactly three parts). Videos: `video_exif_record(ffprobe JSON)` from the format tags (`parse_iso6709`, `parse_container_datetime`, wall clock kept, offset dropped like SQLAlchemy) and `parse_video_creation_time` (local time, `None` before 1980). Fixes F94–F97. The `ExifData` marker row, manual-location keeping and `has_record` are the processor's DB glue (P3-6). `pyfmt::py_repr_f64` is Python's float `repr` (shared with `video.rs`).
- `xmp.rs` (✅ P3-5): `app/xmp.py` without the database. An ElementTree-compatible tree (`parse` on quick-xml: comments/PIs dropped, DOCTYPE refused; `serialize` = `ET.tostring(..., xml_declaration=True)` byte for byte: registered prefixes, `ns0…` in discovery order, all `xmlns` on the root sorted by prefix, `<x />`, ET escaping). `read_tree`, `values`, `coordinate`, `set_value` (`_set`), `sidecar_path`, `atomic_write`; `import_sidecar`/`export_sidecar` on an `XmpMedia` copy of the touched fields (tags by name, the `ExifData` columns, `xmp_state`; a failed import leaves it unchanged, i.e. the savepoint rollback); `export_sidecar` takes the person names and `ensure_media_path_writable` as a callback. `write_gps_sidecar` is `update_exif_gps`'s RAW branch; `link_derivatives` returns the `derived_from_id` decisions (the caller deletes `duplicatemedia` rows of linked photos). `tests/test_xmp.py`'s module tests are unit tests; the scan/API/migration ones move with P3-6/P4/P1-5.
- `geotag.rs` (✅ P3-5b): `update_exif_gps` and `_write_block_reason`. Target by content (`gps_target`): JPEG/WebP EXIF and PNG `eXIf` edited losslessly in place (new GPS IFD + IFD0 copy appended to the existing TIFF block, header repointed, so maker notes and unknown tags keep their offsets; WebP chunks/`VP8X` like piexif), every other format and RAW to the XMP sidecar (`xmp::write_gps_sidecar`), F103. `decimal_to_dms` like Python (half-even seconds). `write_block_reason` probes the same target, with Python's messages. The API decides between `export_sidecar` and `update_exif_gps` (`write_xmp_sidecars` / `write_location_to_files`, P4).
- `conversion.rs` (✅ P3-9): `app/conversion.py` without the database: `is_browser_playable`, `converted_copy_path`/`existing_converted_copy`, `convert_file` (ffmpeg into `<stem>.partial.mp4`, `-progress pipe:1` percentages, stderr to a temp file, cancel kills ffmpeg), `available_name`, `with_mp4_suffix`, `stream_converted` (`ConvertedStream`: `Read`, kills ffmpeg on drop; for `/converted` in P4). `pyfs.rs`: Python's `PurePath.suffix`/`.stem`/`==` and `shutil.move`/`copy2` (Windows: a move onto an existing file writes into it, like `shutil.move`'s copy fallback). The tasks are `omoide-tasks::conversion`.
- `playback`: `/stream` serves the file with Range support (`tower_http::services::ServeFile`). `/converted` serves the transcoded file.

---

## 9. Frontend (`omoide-web`, Dioxus → WASM)

### 9.1 Foundations
- Pin one Dioxus version for the whole port. Use `dioxus-router` with the same URL paths as `frontend/src` (copy the route table from `App.tsx`/the router file) so bookmarks keep working.
- **Styling:** Tailwind via `dx`'s built-in Tailwind support (or plain CSS modules). Recreate the MUI theme as CSS variables (palette, typography, spacing, light and dark).
- **Browser storage (inventory from P0-6), UI-only preferences, keep the same keys:** `themeMode` (ThemeContext), `omoide.profile.onboarding.v1` (ProfileSetupDialog, value `"done"`), `smol.video.volume` (VideoPlayer), `home_widgets_v1` and `otd_enabled` (legacy keys, read only for migration in `homeWidgets.ts`; current widgets live in `general.home_widgets` in config), plus the `useLocalStorageBoolean`/`useLocalStoragePreference`/`useLocalStorageNumber` hooks used by MemoriesRail (collapsed), DuplicatesPage (sort, media type) and SearchResultPage (order by). Check each call site for its key string. Anything shown on the Configuration page must **not** go to localStorage (C6).
- **Runtime flags (inventory from P0-6):** `config.ts` reads `window.runtimeConfig.X` and falls back to `import.meta.env.VITE_*` in dev. The Rust frontend reads only `window.runtimeConfig`; in dev, `dx serve` proxies to a backend that injects it. Keys: those in §8.4, plus **`VITE_GROUP_FACES_BY_VIDEO`**, which the frontend reads but the backend never injects, so it is always the default `true`. Keep that default. `VITE_API_BASE_URL` (dev only) becomes a `dx serve` proxy setting.
- **Component kit (build first, `src/ui/`):** Button, IconButton, Dialog/ConfirmDialog, Drawer (Sidebar), AppBar (Header), Menu, Tabs, Chip, TextField, Select, Autocomplete (TagAdder), Switch, Slider, Snackbar/Toast, Tooltip, Skeleton, Card, Badge, LinearProgress (TasksPanel), Pagination-free infinite list. Use the Dioxus component primitives where they exist.
- **Data layer:** `services/` → `src/api/*.rs` with typed functions returning `omoide-types` DTOs (fetch via `gloo-net` or wasm `reqwest`). Stores (`stores/`, zustand) → global signals in context providers. Hooks → `use_resource`/custom hooks.
- **Infinite scroll:** an IntersectionObserver hook (`web-sys`) + cursor pagination (replaces `react-intersection-observer`, `CursorMediaGrid`).
- **Masonry / grid:** CSS columns, or a JS-free justified layout computed in Rust with a `use_resize` hook (replaces `react-masonry-css` and `use-resize-observer`).
- **Video:** native `<video>` with WebVTT scene track (`/scenes.vtt`) (replaces `react-player`). Keep the behaviour of `StreamingVideo.tsx` and `VideoPlayer.tsx` (conversion fallback).
- **Map:** Leaflet 1.9.4 plus marker clustering via `wasm-bindgen` externs (small hand-written binding module `src/interop/leaflet.rs` + JS shim), for `MapPage`, `MapEditorPage`, and `ClusterMarker`.
- **Graph:** AntV G6 5.x via a JS shim (`src/interop/g6.rs`) for `PersonRelationshipGraph`, capped at `PERSON_RELATIONSHIP_MAX_NODES`.
- **Dates:** `<input type="date">` (replaces `@mui/x-date-pickers`), formatting with `chrono` (replaces `date-fns`).
- **Read-only handling:** port `ReadOnlyBoundary` so mutating controls are hidden when `VITE_API_PRESENTATION_MODE == "true"`.
- **Bundle:** release profile for wasm with `opt-level = "z"`, `lto = true`, `codegen-units = 1`, `panic = "abort"`, plus `wasm-opt -Oz`. Serve brotli-compressed. Target ≤ 3 MB compressed; record actual sizes in §15.

### 9.2 Port order
1. Shell: `Layout`, `Header`, `Sidebar`, `ThemeToggleButton`, `ScrollToTop`, `TasksPanel`, runtime config, router.
2. Library: `IndexPage` (home widgets: `components/home/*`, `MemoriesRail`), `ImagesPage`, `VideosPage`, `FavoritesPage`, `MediaCard`, `CursorMediaGrid`, `MediaListPage`, `SelectionActionBar`, `SelectableMediaTile`.
3. Media detail: `MediaDetailPage`, `MediaDisplay`, `ImageLightbox`, `VideoPlayer`, `StreamingVideo`, `MediaHeader`, `MediaExif`, `MediaContentTabs`, `DetectedFaces`, `MediaAppearances`, `MediaRelatedContent`, `MediaProcessorsTab`, `RerunProcessorsDialog`, `SceneManager`, `Tags`/`TagAdder`, `AddToAlbumDialog`, `BinaryNavigationControls`, `SwipeHint`.
4. Search: `SearchResultPage`, `SceneResultCard`.
5. People: `PeoplePage`, `PersonDetailPage`, `PersonHero`, `PersonEditForm`, `PersonContentTabs`, `PeopleTabContent`, `PeopleSection`, `PersonCard`, `PersonThumbSize`, `SimilarPersonCard`, `FaceGrid`, `FaceCard`, `FaceMediaGroup`, `FaceAppearanceStrip`, `TimelineTab`, `OrphanFaces`, `PersonRelationshipGraph`.
6. Organize: `AlbumsPage`, `AlbumDetailPage`, `EventsPage`, `EventDetailPage`, `EventCard`, `EventFormDialog`, `PlacesPage`, `PlaceMediaPage`, `MapPage`, `MapEditorPage`, `ClusterMarker`, `HighlightsPage`, `TagPage`, `TagDetailPage`, `TagCard`, `TagsSection`, `FolderCard`.
7. Review: `ReviewPage`, `ReviewMediaGrid`, `MaintenanceShell`, `BulkResolveToolbar`, `ActionDialogs`, `DuplicatesPage`, `DuplicateGroup`, `DuplicateMediaCard`, `BlurryPage`, `BrokenMediaPage`, `MissingFilesPage`, `NoExifDatePage`, `NopersonsPage`, `UntaggedPage`, `ShortVideosPage`, `LowResolutionPage`.
8. Settings and stats: `ConfigurationPage` + `components/configuration/*` (18), `ProfileSetupDialog`, `StatisticsPage`.

### 9.3 Page inventory (status)
| Page (`frontend/src/pages`) | Rust | Verified against Python backend | Verified against Rust backend |
|---|---|---|---|
| IndexPage | ⬜ | ⬜ | ⬜ |
| ImagesPage | ⬜ | ⬜ | ⬜ |
| VideosPage | ⬜ | ⬜ | ⬜ |
| FavoritesPage | ⬜ | ⬜ | ⬜ |
| HighlightsPage | ⬜ | ⬜ | ⬜ |
| MediaDetailPage | ⬜ | ⬜ | ⬜ |
| SearchResultPage | ⬜ | ⬜ | ⬜ |
| PeoplePage | ⬜ | ⬜ | ⬜ |
| PersonDetailPage | ⬜ | ⬜ | ⬜ |
| OrphanFaces | ⬜ | ⬜ | ⬜ |
| AlbumsPage | ⬜ | ⬜ | ⬜ |
| AlbumDetailPage | ⬜ | ⬜ | ⬜ |
| EventsPage | ⬜ | ⬜ | ⬜ |
| EventDetailPage | ⬜ | ⬜ | ⬜ |
| PlacesPage | ⬜ | ⬜ | ⬜ |
| PlaceMediaPage | ⬜ | ⬜ | ⬜ |
| MapPage | ⬜ | ⬜ | ⬜ |
| MapEditorPage | ⬜ | ⬜ | ⬜ |
| TagPage | ⬜ | ⬜ | ⬜ |
| TagDetailPage | ⬜ | ⬜ | ⬜ |
| DuplicatesPage | ⬜ | ⬜ | ⬜ |
| BlurryPage | ⬜ | ⬜ | ⬜ |
| BrokenMediaPage | ⬜ | ⬜ | ⬜ |
| MissingFilesPage | ⬜ | ⬜ | ⬜ |
| NoExifDatePage | ⬜ | ⬜ | ⬜ |
| NopersonsPage | ⬜ | ⬜ | ⬜ |
| UntaggedPage | ⬜ | ⬜ | ⬜ |
| ShortVideosPage | ⬜ | ⬜ | ⬜ |
| LowResolutionPage | ⬜ | ⬜ | ⬜ |
| ConfigurationPage | ⬜ | ⬜ | ⬜ |
| StatisticsPage | ⬜ | ⬜ | ⬜ |

Frontend tests: port `frontend/tests/tagging.test.tsx` to `wasm-bindgen-test`, or to plain `cargo test` for its logic.

---

## 10. Parity and contract testing

### 10.1 Python fixture dumper (`scripts/rust_port/dump_parity_fixtures.py`)
**Implemented in P0-5; `docs/rust-port/fixtures/README.md` is the usage doc.** It runs on a copy of the default dev profile (`_isolate.isolate_with_profile_copy`). Every inference runs on the **CPU EP** (`prefer_gpu=False`). Sections can run alone: `--sections media,frames,clip,faces,ram,tagging,phash,blur,scenes,cluster,geocode`.
- **Input set (`fixtures/manifest.json`, 152 items):** each item has `id`, `kind` (image|video), `path`, `source`, `sha256`.
  - **116 real images** from the profile (the 30 most face-rich, all PNG/GIF, plus an even spread; 27 DB rows point to moved files and are skipped).
  - **31 synthetic images** in `fixtures/media/synthetic/`, derived from a face-rich photo:
    - EXIF orientation 1–8 (pixels stored rotated)
    - GPS-tagged JPEG
    - RGBA alpha gradient, palette PNG, 16-bit gray PNG, gray JPEG
    - **HEIC** (pillow-heif/x265)
    - Gaussian-blurred and gamma-darkened variants
    - 40×30 tiny image and extreme panorama
    - 12 tight face crops (padded-retry case)
    - animated GIF
  - **5 videos**, slideshows of real photos at 30 fps with hard cuts:
    - `cuts_h264.mp4`: 4×20 s, GOP 30, with AAC audio
    - `cuts_hevc.mkv`
    - `short_h264.mp4`: 300 frames, so scene detection is skipped
    - `sparse_keyframes.mp4`: GOP 900, so the keyframe pass gives up and the full-decode fallback runs
    - `cuts_vp9.webm`
  - **RAW samples** (user-provided, copied into `media/raw/` by `add_raw_samples.py`, ids `raw_*`): 2 Sony ILCE-6600 ARW (orientation 8 and 1, 1616×1080 previews), 2 Canon EOS 200D CR2 (6000×4000 previews), 1 Ricoh GR IIIx DNG plus its camera JPEG (orientation 8). No CR3/NEF/RAF/ORF/RW2 samples (R14).
- **Outputs in `fixtures/out/`:**
  - `frames/<id>.png` + `frames.json`: `PhotoScene.rgb` reference frames (lossless), plus rgb/gray shapes, source size and orientation.
  - `clip/<model>/`: `meta.json` (image ids, texts, cleaned texts, **token ids**, input names/shapes/types), `image_embeddings.npy` (N×D, order = `meta.image_ids`), `preprocess/<id>.npy` (first 20 images, CHW float32), `text_embeddings.npy` (tag prompts for the default tags, plus multilingual/HTML-entity/whitespace/emoji/over-long/empty texts).
  - `faces/<buffalo_l|buffalo_s>/faces.json`: per frame, (a) **raw SCRFD output** (`det_model.detect`: boxes, scores, kps); (b) per raw face, ArcFace `feat`, `feat_flip` (unnormalized) and `final` (normalized sum), plus frontality; (c) the **full processor flow**: `_analyze`, padded retry used?, merged faces, crop shape, conf/min-pixel filter results, 64F Laplacian variance, normalized embedding. Also the model constants actually used (input mean/std, nms thresh, strides, anchors). `faces/buffalo_l/aligned/<id>_<i>.npy` holds the `norm_crop` output (112×112 BGR uint8).
  - `ram/scores.npy` (images × all 4585 labels) + `meta.json` (signature, label input rank).
  - `tagging/tag_matrix.npy` + `tagging.json`: tags, per-backend (`clip`, `hybrid`) signature, thresholds and per-media predictions (score, threshold, source, matched), plus `make_tag_views` sizes per mode.
  - `phash/phash.json` (all images and videos).
  - `blur/blur.json` (`_laplacian_score` on `PhotoScene.gray` and on the frame) + `blur/gray/<id>.npy` (8 gray arrays for CLAHE unit tests).
  - `scenes/scenes.json`: per video, frame count, fps, keyframe-path scenes, full-decode (`frame_skip=2`) scenes, and the `_detect_video_scenes` result.
  - `cluster/<case>/`, cases `real_faces` (all face embeddings of the profile) and `synthetic_{200,2000,10000}` (seeded 64-d blobs): `embeddings.npy`, `pca_input.npy` (what HDBSCAN received, so PCA and HDBSCAN can be checked separately), `attempt<i>_labels.npy`/`attempt<i>_probabilities.npy` (raw HDBSCAN output before weak-member demotion), `final_labels.npy`, `meta.json` (params per attempt, **relative_validity** per attempt, settings, timings); `real_faces/chinese_whispers_labels.npy` + `ids.json`. Plus `cluster/prototypes.json` (per person, k = 3).
  - `geocode/geocode.json` (734 coordinates: profile GPS points, a world grid, landmarks, edge cases).
  - `versions.json` (package versions + full effective settings) and `timings_*.json`.

### 10.2 Tolerances (`rust/tools/parity`, run as `cargo test -p parity -- --ignored`)
| Check | Pass |
|---|---|
| CLIP preprocess tensor | max abs diff ≤ 2/255 after normalization (resampler); mean abs ≤ 0.002 |
| CLIP image embedding | cosine ≥ 0.999 (all four models; H-14 may need `--features big-models`) |
| CLIP text tokens | **identical** ids |
| CLIP text embedding | cosine ≥ 0.9999 |
| Face detection | same face count on ≥ 99% of images; matched box IoU ≥ 0.98; kps within 1.0 px |
| ArcFace embedding (flip-TTA, normalized) | cosine ≥ 0.995 |
| Frontality | abs diff ≤ 0.01 |
| RAM++ scores | abs diff ≤ 0.01; same thresholded tag set on ≥ 99% of images |
| Image phash | identical on ≥ 99.5% of images, Hamming ≤ 2 for the rest |
| Video phash | Hamming ≤ 2 |
| Blur score | relative diff ≤ 1% |
| Scene cuts (keyframe path) | identical cut timestamps |
| HDBSCAN | ARI ≥ 0.98 vs Python labels; noise ratio within ±1 pt; DBCV abs diff ≤ 0.02 |
| Prototypes | cosine ≥ 0.999 per prototype (same order) |
| Tag predictions | same matched tag set on ≥ 99% of media |
| Geocoding | identical city and country on ≥ 99% |

**End-to-end accuracy gate:** run `scripts/evaluate_tagging.py`-equivalent metrics and the face identification error count (Python reference: 103 errors on 11k named faces with flip-TTA, per the `faces.py` docstring) on the same labelled set. The Rust results must not be worse. *Tagging: `tests/tagging_eval.rs` (P2-12). Face identification: P3-8, once the named faces of a Full-profile copy can be loaded and re-embedded.*

### 10.3 API contract tests (`rust/tools/contract`)
- **Implemented (P0-3):** `scripts/rust_port/record_api.py` runs the FastAPI app in-process (TestClient, no lifespan; it runs migrations, `ensure_vec_tables`, `load_processors` and startup task cleanup itself) on a copy of the default profile, with `static_dir` set to `frontend/dist`, and writes `fixtures/api/NNN_<method>_<slug>.json` plus `index.json`.
  - Each recording holds `request{method, path, template, query, json, files, tasks_executed}` and `response{status, headers subset, body{kind: json|text|binary(len+sha256)}}`. The temp-root path is replaced by `{{ROOT}}`.
  - **Phases, replayed in file order:** `prep` (really runs build_events, geocode_places, find_duplicates and compute_blur_scores so events/places/duplicates exist) → `read` (all GETs, cursor page 2 where a `next_cursor` is returned, sort/filter variants, deliberate 404/422 cases, thumbnails/originals/SPA) → `write` (mutations that mostly restore state: favorites, geo, album/tag/timeline/scene lifecycles, face detach/assign, create person, config save; task launches are recorded **without** running the work, via a patched `_run_task_guarded`) → `destructive` (merges, deletes, resolve actions).
  - Coverage: 121/137 operations. 15 are skipped on purpose (native dialogs, desktop launchers, file-modifying endpoints, profile switching, long library-wide tasks; the list with reasons is `SKIPPED` in the script and in `index.json`). Not recordable with this profile: `DELETE /api/media/{id}/scenes/{scene_id}` (manual scenes need a video). No 5xx responses.
- The contract tool replays them against the Rust server on another copy of the same profile and diffs the JSON. Ignore volatile fields (timestamps of new rows, task ids) through a per-route ignore list in `contract/ignore.toml`.
- `scripts/rust_port/export_openapi.py` writes `docs/rust-port/openapi.json` from FastAPI (`app.openapi()`), keys in declaration order (= the JSON key order FastAPI emits).
- `scripts/rust_port/gen_types.py` generates `rust/crates/omoide-types/src/generated.rs` (all component schemas except the settings models, which `omoide-types::settings` re-exports from `omoide-config`) and `tests/support/generated_dispatch.rs` (operation → request/response type) from it, then runs rustfmt. Never edit the generated files; change the generator or the Python schema and re-run. Hand-written: `extra.rs` (the 46 operations without a response model), `datetime.rs` (`PyDateTime`), `CursorPage<T>`, `ErrorDetail`.

---

## 11. Docker, desktop, CI

### 11.1 Dockerfile (CPU flavor)
```dockerfile
# syntax=docker/dockerfile:1.7
ARG RUST_VERSION=<pin>
FROM rust:${RUST_VERSION}-bookworm AS chef
RUN cargo install cargo-chef --locked && cargo install dioxus-cli --locked --version <pin> \
 && rustup target add wasm32-unknown-unknown
WORKDIR /src

FROM chef AS planner
COPY rust/ .
RUN cargo chef prepare --recipe-path recipe.json

FROM chef AS builder
ARG OMOIDE_BUILD_FLAVOR=cpu
RUN apt-get update && apt-get install -y --no-install-recommends pkg-config && rm -rf /var/lib/apt/lists/*   # libheif is loaded at runtime (P3-2)
COPY --from=planner /src/recipe.json recipe.json
RUN cargo chef cook --release --recipe-path recipe.json -p omoide-server
COPY rust/ .
RUN dx bundle --release --platform web -p omoide-web --out-dir /out/web
RUN if [ "$OMOIDE_BUILD_FLAVOR" = "gpu" ]; then F="--features gpu"; fi; \
    cargo build --release -p omoide-server $F && cp target/release/omoide-server /out/

FROM debian:bookworm-slim                # gpu: nvidia/cuda:<ver>-cudnn-runtime-ubuntu22.04
ARG APP_UID=1000 APP_GID=1000 APP_VERSION=0.0.0-dev OMOIDE_BUILD_FLAVOR=cpu
RUN apt-get update && apt-get install -y --no-install-recommends ffmpeg libheif1 ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && groupadd -g ${APP_GID} appgroup && useradd -u ${APP_UID} -g appgroup -m -s /bin/sh appuser
ENV DATA_DIR=/app/data IS_DOCKER=true OMOIDE_VERSION=${APP_VERSION} OMOIDE_BUILD_FLAVOR=${OMOIDE_BUILD_FLAVOR}
COPY --from=builder --chown=appuser:appgroup /out/omoide-server /usr/local/bin/omoide-server
COPY --from=builder --chown=appuser:appgroup /out/web/public /app/static
RUN mkdir -p /app/data && chown appuser:appgroup /app/data
USER appuser
EXPOSE 8123
CMD ["omoide-server", "--host", "0.0.0.0", "--port", "8123"]
```
- The `dx` output dir layout (`public/`) depends on the version, so check it at kickoff.
- arm64: `docker buildx build --platform linux/arm64`. `ort` download-binaries ships aarch64 Linux builds (*verify*). sqlite-vec is compiled from source, so the special arm64 version pin goes away.
- Keep `docker-compose.yml`, `.env.template`, `omoide.env.example`, and the Makefile targets (`build-image`, `build-image-arm64`) working with the new Dockerfile.

### 11.2 GPU flavor
- Base: **`nvidia/cuda:13.x-cudnn-runtime`** (cuDNN 9). The pinned `ort` prebuilts (§4.0) ship CUDA **13** only, so the CUDA 12 images used by the Python GPU flavor don't work.
- Preferred: `ort` features `download-binaries,copy-dylibs,cuda,tensorrt` on x86_64/aarch64 Linux. The build downloads the `cuda13,tensorrt,nvrtx` package, and `copy-dylibs` places the provider `.so` files next to the binary; copy them into the runtime image. Fallback: `load-dynamic` with the official ONNX Runtime 1.31 GPU tarball and `ORT_DYLIB_PATH`.
- Host requirement: an NVIDIA driver that supports CUDA 13. Document it in the README, since it's stricter than the current CUDA 12 image.
- Write `/app/GPU_BUILD` marker equivalent: an env var `OMOIDE_BUILD_FLAVOR=gpu` exposed via `/api/config`. *Check how the frontend uses `GPU_BUILD`.*
- Smoke test (task P2-0, ✅ 2026-12-07): `rust/tools/gpu-smoke/run.sh` runs CLIP, ArcFace, SCRFD and RAM++ on TensorRT + CUDA in `nvidia/cuda:13.0.2-cudnn-runtime-ubuntu24.04` and compares them with CPU.
- **TensorRT** (user decision 2026-12-07): install `libnvinfer10`, `libnvinfer-plugin10`, `libnvonnxparsers10` = `10.14.1.48-1+cuda13.0` from the CUDA apt repo the base image already has (the `+cudaX.Y` suffix must match the base). Adds ~4.7 GB to the image (6.4 → 11.1 GB in the smoke image, R17). Engines are cached under the models dir in `/app/data`, so they survive container updates; the first load of each model builds its engine (8–37 s).
- `copy-dylibs` creates **symlinks** into ort's download cache (`~/.cache/ort.pyke.io/dfbin/…`), not copies: the runtime stage must copy the provider `.so` files with links dereferenced (`cp -L`), or they dangle (F77).

### 11.3 Desktop (`omoide-desktop`)
- One binary starts the axum server on `127.0.0.1:<free port>` in-process, then opens a tao/wry window at that URL. Static files are embedded with `include_dir!` or shipped next to the binary.
- Windows uses WebView2 (`wry` default; bundle the fixed runtime the way `binary_launcher.py` does with `WEBVIEW2_RUNTIME_PATH` if needed). macOS uses WKWebView. Linux uses WebKitGTK (`libwebkit2gtk-4.1`).
- Folder picker (`/api/config/pick-directory`) via `rfd`. Open file/folder via the `opener` crate.
- ONNX Runtime: DirectML on Windows (`ort` `directml` feature, ship `DirectML.dll`), CoreML on macOS, CPU on Linux.
- Port the boot log, single-instance check, and window icon from `binary_launcher.py` (*read it in full when implementing*).
- Packaging: `cargo-packager` (msi/nsis, dmg/.app ad-hoc signed, AppImage/deb). Keep the README's macOS Gatekeeper instructions.

### 11.4 CI (`.github/workflows/`)
- Add `rust.yml`: fmt, clippy (`-D warnings`), `cargo test --workspace`, `dx build --platform web` check, and parity tests on a small fixture subset (the full set runs only locally or on a manual trigger).
- Matrix: ubuntu, windows, macos (desktop binary), plus docker buildx amd64/arm64 on tags.
- Keep the PyInstaller workflow until cutover. `scripts/release.py` / `make release` take a Rust version source: the workspace `version` in `rust/Cargo.toml`, kept in sync with `pyproject.toml` until cutover (§13 Q4).

---

## 12. Task board

Columns: **ID · Task · Depends on · Acceptance · Status · Owner/Date**

### Phase 0: Contract and reference fixtures
| ID | Task | Deps | Acceptance | Status | Owner |
|---|---|---|---|---|---|
| P0-1 | Pin toolchain, Dioxus, ort, sqlx, sqlite-vec versions; record them | – | Versions in §4.0 | ✅ | 2026-12-06 |
| P0-2 | `scripts/rust_port/export_openapi.py` → `docs/rust-port/openapi.json` | – | File committed; covers all routes in §8.3 | ✅ | 2026-12-06 |
| P0-3 | `scripts/rust_port/record_api.py` + recorded fixtures on a copied profile | – | ≥ 1 recording per route | ✅ | 2026-12-06 |
| P0-4 | Generate baseline DDL from a fresh Alembic-head DB | – | `docs/rust-port/schema/baseline.sql` generated from a migrated fresh DB; drift check against copies of real DBs | ✅ | 2026-12-06 |
| P0-5 | `dump_parity_fixtures.py` + manifest + versions.json | – | All §10.1 outputs generated | ✅ | 2026-12-06 |
| P0-6 | Inventory every env var read in `app/` and every `window.runtimeConfig` / localStorage use in `frontend/src`; add them to §8.1 / §9.1 | – | Lists in plan | ✅ | 2026-12-06 |

### Phase 1: Foundations
| ID | Task | Deps | Acceptance | Status | Owner |
|---|---|---|---|---|---|
| P1-1 | Create `rust/` workspace, toolchain, CI skeleton (fmt/clippy/test) | P0-1 | CI green on an empty workspace | ✅ | 2026-12-06 (local fmt/clippy/test + wasm32 clippy green; GitHub run pending the first push) |
| P1-2 | `omoide-config`: AppSettings, YAML load/save round-trip, presets, profiles, paths | P1-1, P0-6 | Loads real config.yaml copies; round-trip leaves the YAML semantically unchanged | ✅ | 2026-12-06 (profile CRUD endpoints' logic stays with P4 `/api/config`) |
| P1-3 | `omoide-types`: DTOs from openapi.json (generated by `gen_types.py` + hand-written `extra.rs`, serde) | P0-2 | Builds for wasm32; deserializes all recorded responses (P0-3) | ✅ | 2026-12-06 (171/171 JSON responses round-trip incl. key order, 41/41 request bodies) |
| P1-4 | `omoide-db`: pool, pragmas, sqlite-vec static registration, `ensure_vec_tables` | P1-2 | `SELECT vec_version()` works | ✅ | 2026-12-06 |
| P1-5 | Migrations baseline + alembic-head detection; open a **copy** of a real DB read/write | P0-4, P1-4 | Reads media, face embeddings, and KNN results matching Python on the same DB | ✅ | 2026-12-06 (all 18 Alembic revisions ported, see §6.3) |
| P1-6 | Logging (`tracing`) to the same log path; panic hook | P1-2 | Log file appears where Python writes it | ✅ | 2026-12-06 (`omoide_config::logging`; the server/desktop call `init_logging` + `configure_file_logging(data_dir/logs)` in P4/P6) |

### Phase 2: ML (parallel with Phase 1 after P1-1)
| ID | Task | Deps | Acceptance | Status | Owner |
|---|---|---|---|---|---|
| P2-0 | ort session factory + EP fallback; **GPU Docker smoke test** | P1-1 | CPU + CUDA (Docker) + DirectML (Win) sessions load CLIP | ✅ | 2026-12-06: `omoide-ml::session`, CPU + DirectML on the dev box (load-dynamic, F47). 2026-12-07: CUDA EP in `nvidia/cuda:13.0.2-cudnn-runtime-ubuntu24.04` (`rust/tools/gpu-smoke/run.sh`); TensorRT first, with profiles and engine cache, after the user chose to install it (F76) |
| P2-1 | CLIP: download, preprocess, tokenizer, encode (M1–M4) | P2-0, P0-5 | §10.2 CLIP rows pass for all four models | ✅ | 2026-12-06: `omoide-ml::{clip, pillow, download}`; all four models bit-identical preprocess, cosine 1.000000 (CPU) |
| P2-2 | SCRFD detector (M5, M6) + NMS | P2-0, P0-5 | Detection rows pass | ✅ | 2026-12-06: `omoide-ml::{cv, faces::scrfd}`, pack download; 707/519 detections identical (IoU 1.0) |
| P2-3 | norm_crop + ArcFace + flip-TTA (M7) | P2-2 | Embedding row passes | ✅ | 2026-12-06: `faces::{align, arcface}`, `onnx_proto`; min cosine 0.999993 |
| P2-4 | Face processor logic (padding retry, frontality, filters, thumbnails) | P2-3, P3-1 | Fixture face sets match | ✅ | 2026-12-06: model-level part in `faces`. 2026-12-07: processor part in `omoide-tasks::processors::faces` (sharpness filter, thumbnails, DB writes, video frame sampling, re-run dedupe); `faces`/`full` fixture runs: 1051 faces, boxes exact, embedding cosine ≥ 0.999995 |
| P2-5 | RAM++ (M8): download/verify, mmap npy, predict | P2-0 | RAM rows pass | ✅ | 2026-12-06: `omoide-ml::ram`; 147 × 4585 scores bit-identical |
| P2-6 | Tagging (A8) + ported Python tagging tests | P2-1, P2-5 | Tests pass; tag predictions row passes | ✅ | Pure scoring core in `omoide_ml::tagging`; DB parts (`TaggingFeature`, feedback queries, `apply_tag_predictions`) move to P3 |
| P2-7 | pHash image + video (A4) | P0-5 | phash rows pass | ✅ | Images bit-identical; video timestamps + majority vote ported, frame grabbing (ffmpeg) and the video rows move to P3-4 |
| P2-8 | Blur score with CLAHE (A5) | P0-5 | blur row passes | ✅ | `omoide_ml::blur` + CV primitives in `cv`; also `task_score` for the `compute_blur_scores` task (P3-9) and `np_var_f64` for the face sharpness filter (P2-4) |
| P2-9 | PCA + HDBSCAN (probabilities, DBCV, eom/leaf, epsilon) (A1) | P0-5 | HDBSCAN row passes on all cluster cases; 15k batch < 60 s on 8 cores | ✅ | `omoide_ml::cluster::{hdbscan, pca}` + attempt loop; DBCV not ported (never runs in Python, F6). 10k points 5.4 s on 20 threads, so 15k ≈ 12 s |
| P2-10 | Chinese Whispers, trimming, prototypes, matching (A2, A3) | P2-9 | prototype row passes; matching assigns identically on fixtures | ✅ | Pure cores in `omoide_ml::cluster::{cw, prototypes, rng}`; the DB side (seed filter, prototype loading with the quality filter, assignment writes, merging, relationships) is P3-8 |
| P2-11 | Reverse geocoding (A7) | – | geocode row passes | ✅ | `omoide_ml::geocode` with the embedded `rg_cities1000` dataset; the task loop (`city = name or "Unknown"`, `country = cc`, batches) is P3-9 |
| P2-12 | End-to-end accuracy gate (tagging eval + face identification errors) | P2-1…P2-10 | Not worse than Python | ✅ | 2026-12-06: tagging gate `tests/tagging_eval.rs` (COCO128 pilot + validation sample): every holdout metric identical to Python. The face identification count moved to P3-8's acceptance (needs named faces of a Full copy and the processor/DB pipeline; Python has no script for it) |

### Phase 3: Media and tasks
| ID | Task | Deps | Acceptance | Status | Owner |
|---|---|---|---|---|---|
| P3-1 | ffmpeg discovery, ffprobe JSON, hw-accel probing | P1-2 | Same accel choice as Python on the dev box | ✅ | 2026-12-07: `omoide-media::{process, ffmpeg, probe, accel}`; path, encoder/hwaccel sets, accel choice and ffprobe JSON identical (F78–F80) |
| P3-2 | Image decode (RAW preview, HEIF, orientation) | P1-1 | Decodes all fixture formats | ✅ | 2026-12-07: `omoide-media::{decode, heif, frames}`; 147/147 photo frames and 8/8 gray planes bit-identical, phash end to end 147/147 (F81–F83) |
| P3-3 | Thumbnails (folder rotation, sizes, JPEG quality) | P3-2 | Output path and dimensions identical | ✅ | 2026-12-07: `omoide-media::thumbnails`; 316/316 thumbnails byte-identical to Python (manifest + generated extras, fixed reference for F90/F91), same relative paths; rotation sequence identical |
| P3-4 | Scene detection keyframe + fallback (A6), `split_video`, frame sampling | P3-1 | scene row passes; video phash rows (Hamming ≤ 2, §5.7) | ✅ | 2026-12-07: `omoide-media::video`; scenes, frames, thumbnails and video hashes identical to Python on the fixture videos (F84–F88). Thumbnail storage plugs in with P3-3 |
| P3-5 | EXIF processor + XMP read/write (+ port `test_xmp.py`) | P3-2 | Tests pass; EXIF rows equal Python on fixtures | ✅ | 2026-12-07: EXIF extraction + XMP module + RAW GPS sidecar; the processor's DB glue goes with P3-6, file GPS writes with P3-5b |
| P3-5b | Geotag writes into files: `update_exif_gps` (JPEG EXIF insert, other formats), `_write_block_reason` | P3-5 | GPS read back equal to Python's write on fixture copies; originals of other formats handled per §16 | ✅ | 2026-12-07: `omoide-media::geotag`; GPS identical to Python on 45 cases, originals' EXIF preserved, other formats to the sidecar (F103) |
| P3-6 | Processor trait, registry, `media_processing` batch loop, failures, cancellation | P1-5 | Processes a fixture library end-to-end | ✅ | 2026-12-07: `omoide-db::repo` (+ `tagging`), `omoide-tasks` (session, state, heavy writer, trait, registry, the three loops), EXIF/blur/embedding/faces/auto-tagger processors; fixture library identical to Python in the core, faces and full runs (0 differences) |
| P3-7 | Scan (+ blacklist, settle, missing detection), cleanup, pipeline chaining | P3-6 | Same media rows as a Python scan of the same folder | ✅ | 2026-12-08: `omoide-tasks::{scan, maintenance, pipeline, sidecars}`; `scan` parity test (5 steps: scan, cleanup + rescan, recovery, auto cleanup with/without grace): every row, task, failure and thumbnail identical to Python (F113–F119) |
| P3-8 | Person clustering task, merging, relationships, persons helpers | P2-10, P1-5 | Same persons on a fixture library (ARI ≥ 0.98); face identification errors on the named faces of a Full-profile copy not worse than Python (P2-12) | ✅ | 2026-12-08: `omoide-tasks::person_clustering`, `omoide-db::repo::{clustering, persons}`; parity test `clustering` (fixture: CW identical, HDBSCAN ARI 1.0/0.996) and `full_identification_not_worse` with `score_identification.py` on a Full copy (107,420 faces, 43 labels): CW 20 errors (Python 20), HDBSCAN 12 (Python 13) |
| P3-9 | Duplicates task, blur task, events, geocode places, conversion, backfills, export, organize | P3-6 | Each task matches Python on fixtures | ✅ | 2026-12-08: `omoide-tasks::{duplicates, blur_scores, organize, conversion, backfill, export}`; parity tests `duplicates`, `blur_scores`, `organize`, `conversion`, `backfill`, `export` (each from its `dump_*_fixtures.py`) identical to Python except F128's geocoding ties (the test accepts a place at the same coordinates) and ONNX rounding in the quality backfill (≤ 1.2e-7) |
| P3-10 | Task state/progress, startup/shutdown cleanup, scheduler (auto-scan; runs in presentation mode) | P3-7 | Auto-scan imports while presentation mode is on | ⬜ | |

### Phase 4: API server
| ID | Task | Deps | Acceptance | Status | Owner |
|---|---|---|---|---|---|
| P4-1 | axum skeleton: error shape, CORS, trailing-slash handling, presentation guard, static + SPA runtimeConfig, thumbnails/originals/stream | P1-5 | React frontend loads against Rust server | ⬜ | |
| P4-2 | Contract tool (`rust/tools/contract`) | P0-3 | Runs and reports per-route diffs | ⬜ | |
| P4-3…n | Port route groups in the order media → search → person/faces → tags → tasks → albums/events/places → review endpoints → config/profiles → stats/memories | P4-1, P3-* | Each §8.3 row ✅ with a clean contract diff | ⬜ | |
| P4-x | Full React frontend smoke test against the Rust backend (every page) | all P4 | No console/API errors | ⬜ | |

### Phase 5: Dioxus frontend (can start after P1-3, against the Python backend)
| ID | Task | Deps | Acceptance | Status | Owner |
|---|---|---|---|---|---|
| P5-1 | `omoide-web` skeleton, router, runtimeConfig, theme, API client | P1-3 | Builds with `dx serve`; proxies to the Python backend | ⬜ | |
| P5-2 | UI component kit (§9.1) | P5-1 | Storybook-like demo page | ⬜ | |
| P5-3 | Leaflet and G6 interop modules | P5-1 | Map and graph render with real data | ⬜ | |
| P5-4…11 | Port groups 1–8 from §9.2 | P5-2 | §9.3 rows ✅ | ⬜ | |
| P5-12 | WASM size and performance pass | P5-11 | ≤ 3 MB brotli; grid scroll smooth with 10k items | ⬜ | |

### Phase 6: Packaging
| ID | Task | Deps | Acceptance | Status | Owner |
|---|---|---|---|---|---|
| P6-1 | Dockerfile CPU amd64/arm64 | P4-x, P5-11 | `docker compose up` with the existing compose/env files works | ⬜ | |
| P6-2 | Dockerfile GPU (incl. TensorRT, §11.2) | P6-1, P2-0 | TensorRT + CUDA EPs active in the logs; engine cache persists in `/app/data` | ⬜ | |
| P6-3 | Desktop binary (Win/macOS/Linux) + packaging | P4-x, P5-11 | Installs and runs; DirectML/CoreML active | ⬜ | |
| P6-4 | CI release workflow; `make release` integration; CHANGELOG | P6-1…3 | Tag produces all artifacts | ⬜ | |

### Phase 7: Cutover
| ID | Task | Deps | Acceptance | Status | Owner |
|---|---|---|---|---|---|
| P7-1 | Beta on copies of real profiles (large library); performance comparison | P6-* | No reprocessing needed; throughput ≥ Python | ⬜ | |
| P7-2 | Python/Rust co-existence check: the Python v0.7.x app can still open the DB after Rust has used it (rollback path) | P7-1 | Rollback works | ⬜ | |
| P7-3 | Remove the Python app and React frontend, update README/Docker Hub docs | P7-2 | Release | ⬜ | |

---

## 13. Risks and open questions

| # | Item | Mitigation / decision needed |
|---|---|---|
| R1 | Preprocessing drift silently degrades search and face matching | Parity gates (§10) block downstream work |
| R2 | HDBSCAN parity (probabilities and DBCV semantics) | Own implementation following the `hdbscan` library; ARI gate; fallback: run the Python clustering sidecar behind a flag during the beta |
| R3 | MUI replacement effort dominates the schedule | Build the UI kit first; port page groups in order |
| R4 | Dioxus API churn | Pin the version; upgrade only between phases |
| R5 | ONNX Runtime GPU packaging (CUDA/cuDNN version matrix) | **Closed (P2-0):** ort's `cuda13,tensorrt,nvrtx` prebuilt (ORT 1.31) runs CLIP on the CUDA EP in `nvidia/cuda:13.0.2-cudnn-runtime-ubuntu24.04` (cuDNN 9) with no extra libraries; the provider `.so` files land next to the binary (`copy-dylibs`) |
| R6 | sqlite-vec on-disk format compatibility across versions | **Closed (P1-5):** Rust reads a Python-written DB copy with identical KNN ids/distances |
| R7 | OpenCV vs pure-Rust numerical differences (INTER_LINEAR resize in SCRFD, warpAffine, CLAHE) | Tolerances in §10.2; if they fail, consider the `opencv` crate for those calls only |
| R8 | WebKitGTK/WebView2 differences in the desktop shell | Test early in P6-3 |
| R9 | Real DBs drift from the fresh-head schema (tables from `create_all` have no DEFAULTs or cascades) | Rules in §6.1: explicit column values, explicit dependent deletes, column-presence checks |
| R10 | No prebuilt ONNX Runtime for Intel macOS (x86_64-apple-darwin) in ort rc.15 | CI releases are arm64 macOS only today; if Intel Macs are needed, build ORT ourselves or use `load-dynamic`. Decide in P6-3 |
| R11 | `ort` 2.x is still a release candidate (rc.15) | Pinned exactly; review the changelog before each bump |
| R12 | GPU Docker moves from CUDA 12 to CUDA 13 (driver requirement goes up) | Document it; fall back to `load-dynamic` with a CUDA 12 ORT build if users need it |
| R13 | 46 of 137 API operations have no response schema in OpenAPI (untyped dict responses) | Write their Rust types from the recorded responses (P0-3) |
| R14 | No RAW (and no real phone video/HEIC) samples in the dev profile, so RAW preview extraction has no parity fixture | **Partly resolved 2026-12-07:** user samples for ARW, CR2 and DNG (§10.1); TIFF-based RAW previews are now byte-identical to LibRaw's. Still none for CR3 (ISO BMFF), NEF, RAF, ORF, RW2: those use the TIFF walk if TIFF-based, else rawler's preview (F81). Synthetic HEIC/videos cover the rest |
| R15 | Pillow `draft()` JPEG DCT scaling + OpenCV INTER_AREA define the frames every model sees | `turbojpeg` scaled decode + exact INTER_AREA port; frame-parity test against `out/frames` (§5.2) |
| R16 | Python behavior that is accidental, e.g. HDBSCAN never using DBCV (no pandas), `OMOIDE_SCAN__VIDEO_SUFFIXES` ignored, presets overwriting explicit values | Replicate first (§0.4) and list each case in the decision log; revisit in the optimization phase |
| R17 | TensorRT makes the GPU image ~4.7 GB bigger, and engine caches take about a model's size again on disk (RAM++ 893 MB, CLIP B-32 355 MB, ArcFace 238 MB) | Accepted for the speed and memory (F76). If image size matters: a slim variant without TensorRT (the session factory already falls back to CUDA), or load TensorRT from a volume |
| Q1 | Keep REST, or move to Dioxus server functions after cutover? | Default: keep REST |
| Q2 | Port all 18 Alembic migrations, or require upgrading via Python ≥ 0.7.7 first? | **Decided in P1-5: ported** (the dev DB itself is two revisions behind; requiring Python first would strand users) |
| Q3 | sqlx or rusqlite? | Default: sqlx; switch if extension registration is a problem |
| Q4 | Single version source after cutover (Cargo.toml) and `scripts/release.py` changes | Decide in P6-4 |
| Q5 | Should the InsightFace non-commercial license be addressed? | Product decision, independent of the port |

### 13.1 Later work (after parity, §0.4)
_Improvements found while porting that would change behavior; the findings' "Later" column has the rest._

| # | Item | Source |
|---|---|---|
| L1 | TensorRT fp16 as an opt-in setting: another 2–3× faster and less GPU memory, cosine ≥ 0.99994 (check C3/C4 and the tagging gate first) | F76 |
| L2 | Probe hardware encoders with a frame NVENC accepts (e.g. 256×256), so NVIDIA GPUs get `h264_nvenc` for conversion | F80 |
| L3 | Decode JPEG thumbnails with DCT scaling (`draft` to ≥ 2× the thumbnail, as Pillow's `thumbnail` intends): large photos decode up to 8× faster. Changes thumbnail pixels slightly | F90 |
| L4 | Decode RAW previews with `draft` like other JPEGs (Python's `open_image` loads them first, so a 6000×4000 preview always decodes at full size): about 4× faster frame loading for RAW; changes frames/blur slightly | F102 |
| L5 | Profile `merge_similar_persons` on a large library and batch it (merge all pairs above the threshold per round, rebuild each touched centroid once): it dominates clustering time on big libraries | F135 |

---

## 14. Decision log
| Date | Decision | Reason | By |
|---|---|---|---|
| 2026-12-06 | CSR Dioxus (WASM) + axum REST, shared `omoide-types` | Keeps the API contract; halves can be ported independently | initial plan |
| 2026-12-06 | Keep all models (ONNX via `ort`); no replacements | All are ONNX; replacing them would break embedding compatibility (C2–C4) | initial plan |
| 2026-12-06 | Pure-Rust image ops instead of the `opencv` crate | Avoids system OpenCV and clang in every build; ops are small | initial plan |
| 2026-12-06 | Call the ffmpeg CLI instead of `ffmpeg-next` | Same as Python today; simpler cross-platform builds | initial plan |
| 2026-12-06 | Statically link sqlite-vec | Removes vec0 dynamic loading issues | initial plan |
| 2026-12-06 | Version pins in §4.0 (Rust 1.99.1, Dioxus 0.7.10, ort =2.0.0-rc.15 / ORT 1.31.0, sqlx 0.9.1 + libsqlite3-sys 0.37 bundled, sqlite-vec 0.1.9) | Newest stable versions on 2026-12-06; resolution verified | P0-1 |
| 2026-12-06 | YAML via `serde_norway` | `serde_yaml` deprecated, `serde_yml` unmaintained | P0-1 |
| 2026-12-06 | GPU Docker on CUDA 13 + cuDNN 9 using ort prebuilts | Only CUDA 13 prebuilts exist for ORT 1.31 | P0-1 |
| 2026-12-06 | Baseline schema lives in `docs/rust-port/schema/baseline.sql`, copied into the omoide-db crate in P1-5 | The crate doesn't exist yet; keeps one generated source | P0-4 |
| 2026-12-06 | Python helper scripts for the port must import `_isolate.py` first | Importing `app` otherwise touches real profiles (memory `smol-environment-facts`) | P0-2 |
| 2026-12-06 | Dioxus with default features (not `default-features = false`) | Without them the `rsx!`/`launch` macros and the web renderer are missing; the web target is selected by `dx` | P1-1 |
| 2026-12-06 | `default-members` exclude `omoide-web` and `omoide-desktop`; CI has a separate wasm32 clippy job | Plain `cargo test` must not need the wasm target or webview system libs | P1-1 |
| 2026-12-06 | `serde_json` with `preserve_order` workspace-wide | JSON key order mirrors Python dict order (API responses, saved settings) | P1-2 |
| 2026-12-06 | Settings code takes a `RuntimeEnv` (config dir, IS_DOCKER, is_binary, OMOIDE_* vars) instead of reading the process env | Tests and tools run against throwaway dirs; the real bootstrap.yaml can't be touched by accident | P1-2 |
| 2026-12-06 | `is_binary` is decided by the executable (desktop `true`, server/Docker `false`) | Rust has no `sys.frozen`; it keeps selecting CW vs HDBSCAN like the PyInstaller build | P1-2 |
| 2026-12-06 | `general.data_dir` is always anchored to the active profile, also on the first load | Python's first load would use a stale `data_dir` from config.yaml (only reloads re-anchor), opening another profile's DB; Python never writes the key | P1-2 |
| 2026-12-06 | Known config parse differences accepted: YAML 1.2 (`serde_norway`) vs PyYAML 1.1 (`yes`/`on` in string fields, `1.0e3` as a number) and non-ASCII digits in env ints | Only hand-edited oddities differ; Rust is more lenient, never stricter | P1-2 |
| 2026-12-06 | No SQLite shared-cache mode (Python's URL has `cache=shared`) | Deprecated by SQLite, table-level `SQLITE_LOCKED` errors; WAL + busy timeout 30 s + `foreign_keys=ON` + 15 connections as in Python | P1-4 |
| 2026-12-06 | HDBSCAN attempts are scored with the fallback score only | That is what Python actually runs (DBCV needs pandas, which isn't installed) | P0-5 |
| 2026-12-06 | Port all 18 Alembic revisions in Rust; `alembic_version` stays the version record, no sqlx migrations (resolves Q2) | Old DBs (incl. the dev DB) upgrade like in Python; both apps can open the same DB during the transition | P1-5 |
| 2026-12-06 | Dropped the sqlx `migrate` feature | No sqlx migrations are used | P1-5 |
| 2026-12-06 | Logging lives in `omoide_config::logging` (default feature `logging`), with a hand-written size-based rotator | Server and desktop share it; `tracing-appender` only rotates by time, Python rotates at 5 MiB × 5 | P1-6 |
| 2026-12-06 | `omoide-config` builds for wasm32 too | The web Config page can reuse `AppSettings` instead of a duplicate type | P1-2 |
| 2026-12-06 | `omoide-types` is generated from openapi.json (`gen_types.py`), not hand-written; the plan said hand-written | 131 structs/enums with exact field order, nullability and pydantic defaults; hand-writing invites drift. Hand-written only where the schema says nothing (`extra.rs`) | P1-3 |
| 2026-12-06 | Settings DTOs are `omoide-config`'s types, re-exported (`omoide_types::settings`) | One validating implementation of `AppSettings` (lax pydantic rules) for server and web | P1-3 |
| 2026-12-06 | Datetimes in DTOs are `PyDateTime` (naive, Python `isoformat()` spelling), dates are `chrono::NaiveDate` | chrono's serde form prints `.450` where Python prints `.450000` | P1-3 |
| 2026-12-06 | All `app.pagination.CursorPage[T]` copies map to one generic `CursorPage<T>` | Seven identical schemas in openapi.json (per-module copies and generics) | P1-3 |
| 2026-12-06 | DTO serialization: all fields always present, `None` → `null`; deserialization: missing fields take pydantic's default, unknown fields are ignored | FastAPI's behavior | P1-3 |
| 2026-12-06 | Execution providers are `omoide-ml` crate features (`cuda`, `tensorrt`, `rocm`, `migraphx`, `directml`, `coreml`) forwarding to ort; binaries pick theirs (desktop Windows: `directml`, GPU Docker: `cuda,tensorrt`) | ort gates the EP types behind features and downloads a matching prebuilt per feature set | P2-0 |
| 2026-12-06 | `omoide-ml` feature `load-dynamic` (runtime-loaded ONNX Runtime via `ORT_DYLIB_PATH`) | Escape hatch for old MSVC toolsets (F47), Intel Macs (R10) and a CUDA 12 ORT (R12) | P2-0 |
| 2026-12-06 | One process-wide `ort` `Environment` (`omoide_ml::session::environment`); each GPU provider is registered individually, failures are skipped with a warning; a failing session commit falls back to CPU | Mirrors ONNX Runtime Python (drops a failing EP, keeps the rest) plus `create_onnx_session`'s CPU fallback; the logged provider list is what actually registered | P2-0 |
| 2026-12-06 | Image resizing is a bit-exact port of Pillow's `ImagingResample` (`omoide_ml::pillow`), not `fast_image_resize` | Identical CLIP input tensors (max diff 0 on 147 frames × 4 models) instead of a tolerance; thumbnails and other `Image.resize` callers reuse it | P2-1 |
| 2026-12-06 | `html.unescape` is ported from CPython with generated HTML5 entity tables (`gen_html_entities.py`), not `html-escape` | Python's no-semicolon prefix matching, invalid-charref table and `str.split` whitespace set give different text → different tokens | P2-1 |
| 2026-12-06 | Model downloads use blocking `reqwest` (rustls) on worker threads; `omoide-ml` takes plain strings/paths (`hf_repo`, `models_dir`, `prefer_gpu`), not `AppSettings` | Python downloads synchronously inside the loader; keeps `omoide-ml` independent of `omoide-config` and callable from `spawn_blocking` | P2-1 |
| 2026-12-06 | The OpenCV calls of the face pipeline are ported bit-exactly in `omoide_ml::cv` (`resize_linear` incl. the exact-2× INTER_AREA path, `warp_affine`, `copy_make_border`), checked against cv2 4.11 output hashes | Detector input and aligned crops then equal Python's, so detection counts and boxes match exactly instead of within a tolerance; `imageproc`/`fast_image_resize` round differently | P2-2 |
| 2026-12-06 | `FaceAnalyzer` loads exactly the detector of the configured pack and buffalo_l's `w600k_r50.onnx` (by file name), not every ONNX file of the pack | InsightFace opens sessions for all five files and drops three (F57); the routing by input shape adds nothing for the fixed packs Omoide supports | P2-2 |
| 2026-12-06 | `nalgebra` for the Umeyama 2×2 SVD (float64) | The float32 LAPACK result can't be reproduced bit-exactly anyway; 394 of 8.87M aligned pixels differ (F60) | P2-3 |
| 2026-12-06 | `tag_embeddings.npy` is memory-mapped (`memmap2`, the one `#[allow(unsafe_code)]` in the workspace) and viewed with `ndarray-npy` | Same memory profile as numpy's `mmap_mode="r"` (479 MB file); reading it per prediction would copy it each time | P2-5 |
| 2026-12-06 | `omoide-ml` depends on `omoide-config` (no default features) for `pypath` | Configured model paths must get Python's `Path(...).expanduser()` / `resolve()` semantics; one implementation | P2-5 |
| 2026-12-06 | `omoide_ml::tagging` is DB-free: `TagDetector` takes feedback rows and stored/fresh vectors from the caller, and text encoding goes through a `TextEncoder` trait (impl for `ClipEncoder`) | Keeps `omoide-ml` free of `omoide-db`; the scoring core is unit-testable with fake encoders; the queries move to the P3 service layer | P2-6 |
| 2026-12-06 | `turbojpeg` is built with `default-features = false, features = ["image", "cmake"]` (no `require-simd`) | The default build fails without `nasm`. Without SIMD, all 138 fixture JPEGs decode bit-identically to Pillow. Docker images install `nasm` for speed; SIMD bit-exactness must be re-checked there (P3-2) | P2-7 |
| 2026-12-06 | phash DCT: own recursive even/odd DCT-II instead of `rustdct` or a direct sum | Flat or mirror-symmetric inputs must give exactly zero AC terms like FFTPACK, or the median comparison flips (F64); 32-point DCTs are cheap | P2-7 |
| 2026-12-06 | Blur CV primitives are ported bit-exactly in `omoide_ml::cv` (`INTER_AREA`, `RGB2GRAY`, CLAHE, Laplacian) plus numpy's pairwise float sum, instead of `imageproc`/`fast_image_resize` | `laplacian_score` must match within 1 %, and exact ports make it bit-equal; checked against OpenCV 4.11 hashes in unit tests | P2-8 |
| 2026-12-06 | PCA replicates sklearn's solver choice and, for the randomized solver, numpy's `RandomState(42)` start matrix (MT19937 + legacy Gaussian); the range is computed in float64 with QR normalization instead of float32 LU | The randomized start decides real-face clusters (ARI 0.95 with exact PCA, 0.989 with the replica); the normalization doesn't change the subspace | P2-9 |
| 2026-12-06 | Single-linkage edges are sorted stably (ties by Prim order); numpy's unstable `argsort` order isn't replicated | numpy's SIMD quicksort orders ties by CPU-dependent kernels (AVX2 vs AVX-512), so Python itself isn't reproducible across machines; ARI stays ≥ 0.98 | P2-9 |
| 2026-12-06 | No rayon: the O(n²) HDBSCAN loops use `std::thread::scope` chunks | Two hot loops don't justify a new dependency; 10k points take 5.4 s | P2-9 |
| 2026-12-06 | Chinese Whispers replicates numpy's `default_rng(42)` (SeedSequence + PCG64 + list shuffle) exactly instead of using a Rust RNG with the same seed | Exact shuffles give ARI 1.0 against Python at about 150 lines of code; a different RNG would make desktop clusters differ from Python on every run | P2-10 |
| 2026-12-06 | Clustering/matching cores in `omoide-ml` take plain slices (embeddings, person ids, per-video `(row, timestamp)` lists); queries and writes stay in `omoide-tasks` | Same split as tagging (P2-6): pure, fixture-testable code in `omoide-ml`, no DB dependency | P2-10 |
| 2026-12-06 | Own degree-space k-d tree over a vendored copy of `rg_cities1000.csv` (deflate zip, `include_bytes!`) instead of the `reverse_geocoder` crate | The crate measures on the unit sphere and so differs from Python on 1.4 % of real photos; its records are private. The vendored file is the one the Python wheel ships, so geocoding stays offline | P2-11 |
| 2026-12-06 | The tagging gate compares against Python's scores re-evaluated with the current protocol, with RAM++ scored by Python on CPU (`dump_ram_lab_cpu.py`), not against the stored reports | The pilot report predates the 0.20 cutoff (F73) and Python's RAM++ ran on DirectML (F74); both are differences in the reference, not in the port | P2-12 |
| 2026-12-06 | The face identification half of P2-12 moves to P3-8 | Needs the named faces of a Full-profile copy, the source images and the processor/DB path; the embedding level already matches (cosine ≥ 0.999993, P2-3) | P2-12 |
| 2026-12-07 | GPU flavor ships TensorRT 10 and puts `TensorrtExecutionProvider` **before** CUDA (Python: after CUDA, never used) | User decision: lower GPU memory and faster inference. Measured fp32: ArcFace 4.7 → 3.3 ms, SCRFD 10 → 5.2 ms, ViT-L-14 30 → 24 ms and 2070 → 1224 MiB, cosine vs CPU ≥ 0.999996 | P2-0 |
| 2026-12-07 | TensorRT runs fp32 with engine + timing cache in `<model dir>/tensorrt/` and profiles from `SessionOptions`; a failing TensorRT session is retried with CUDA before CPU | fp32 keeps C3/C4 as they are (fp16 would be another 2–3× faster at cosine 0.99994 on ArcFace: §13.1 L1); caching next to the model needs no new setting and goes away with the model | P2-0 |
| 2026-12-07 | `omoide-media` takes plain arguments (`general.ffmpeg_path`, `data_dir`, `prefer_gpu`), not `AppSettings`; the found ffmpeg dir is kept in process state instead of `PATH`/`FFMPEG_PATH` | Same rule as `omoide-ml` (§14 P2-1); `std::env::set_var` is unsafe in edition 2024 and racy with threads | P3-1 |
| 2026-12-07 | libheif is loaded at runtime through a small FFI (`omoide-media::heif`, `libloading`) instead of `libheif-rs` | `libheif-sys` on Windows MSVC only builds through vcpkg (not on the dev box, slow to set up); runtime loading needs nothing at build time, lets the dev box use pillow-heif's exact libheif 1.23.6 (bit-identical frames) and the desktop build bundle a DLL. Only the stable prefix of `heif_decoding_options` is touched | P3-2 |
| 2026-12-07 | `omoide-media` depends on `omoide-ml` (INTER_AREA, Pillow luma) | `load_photo_scene` needs both; `omoide-ml` doesn't depend on media, so there's no cycle | P3-2 |
| 2026-12-07 | Video headers, full-decode scene detection and phash frames go through the ffmpeg/ffprobe binaries, replicating OpenCV's rules, instead of linking OpenCV or `ffmpeg-next` | Keeps "pure Rust image ops + ffmpeg CLI" (§14, initial plan); on the fixtures every scene bound, frame and hash is identical | P3-4 |
| 2026-12-07 | The video module is `omoide-media::video` (not `scenes`); scene thumbnails are encoded there and stored by a caller-supplied `SaveThumb` callback | Frame extraction, scenes and video hashing share the ffmpeg plumbing; the thumbnail folder rotation belongs to P3-3 | P3-4 |
| 2026-12-07 | `serde_json` gets `float_roundtrip` workspace-wide | Without it serde_json parses some decimals 1 ULP off (F88); Python's `json` parses exactly, so config, API bodies and fixtures would drift | P3-4 |
| 2026-12-07 | Python bugs are fixed in the port instead of replicated (§0.4); fixes are listed in §16.1 and parity compares against Python with the same fix | User: "we don't need to continue bugs in the rewrite"; patching the generator keeps parity exact while the bug goes away | User (P3-4 fix) |
| 2026-12-07 | The Pillow resize port grows to cover `thumbnail()`: box-aware `resize_u8_box`, `reduce_u8` (`Reduce.c`), `resize_u16_box` (`I;16`), and NEAREST with the accumulated step of `ImagingScaleAffine` | Thumbnails become byte-identical JPEGs (316/316) instead of a pixel tolerance; the old float NEAREST picked other pixels (35 of 360 columns for 4032 → 360) | P3-3 |
| 2026-12-07 | Thumbnails are not scaled up (F90): images ≤ 360 px wide keep their size, videos use `scale='min(360,iw)':-1` | `thumbnail((360, -1))` was meant as "at most 360 wide"; the `-1` defeated Pillow's check, upscaling tiny images and failing outright for tall strips (360×120000). The grid scales thumbnails in CSS anyway | User rule (§0.4), P3-3 |
| 2026-12-07 | Thumbnail functions take `thumb_dir` and `thumb_dir_folder_size` as arguments; the folder cache is process-wide like Python's | Same plain-argument style as the rest of `omoide-media` (no `AppSettings` dependency) | P3-3 |
| 2026-12-07 | P3-5 is split: EXIF/XMP logic as pure functions now; the EXIF processor's DB glue (marker row, manual location, `has_record`) with P3-6; geotag writes into originals (`update_exif_gps` for JPEG and others, `_write_block_reason`) as P3-5b | The DB glue needs `omoide-tasks`' processor frame; file writes need their own fixture copies and checks | P3-5 |
| 2026-12-07 | XMP uses its own small ElementTree on quick-xml with an ElementTree-identical serializer, not a general XML DOM crate | Sidecars are rewritten files users diff and sync: matching `ET.tostring` byte for byte means no churn when Python and Rust write the same library; the ET rules (prefix numbering, root-only `xmlns`, escaping) are small | P3-5 |
| 2026-12-07 | `import_sidecar`/`export_sidecar` work on `XmpMedia` (a copy of the fields they touch) instead of DB rows | Keeps `omoide-media` free of `omoide-db`; an import that fails leaves the copy unchanged, which is the savepoint rollback the scanner relies on | P3-5 |
| 2026-12-07 | TIFF-based RAW previews: Rust walks the IFDs (chain, `SubIFDs`, Exif IFD) and takes the largest baseline/progressive JPEG (`JPEGInterchangeFormat` or a single JPEG strip), then opens it as a JPEG; rawler only for other RAW | Matches LibRaw's choice byte for byte on all samples, so frames, phash, blur and thumbnails are identical to Python; rawler's decoded preview differed in decoder and orientation (F81) | P3-5 |
| 2026-12-07 | RAW samples come from the user's own camera files, copied into the gitignored fixtures by `add_raw_samples.py` (source paths as arguments, never committed) | R14; the originals are only read | User |
| 2026-12-07 | GPS writes edit the EXIF TIFF block losslessly instead of porting piexif's load/dump byte for byte; parity is the GPS read back, preserved fields and untouched pixel data | piexif's rebuild drops tags and breaks maker notes (F103); byte identity would mean replicating that | P3-5b |
| 2026-12-07 | Tasks run synchronously on blocking threads with a `Session` that `block_on`s the async sqlx repositories; autocommit plus explicit `BEGIN IMMEDIATE` units where Python commits, never across inference | Mirrors Python's threaded tasks and keeps the processors simple; holding no write transaction during inference keeps API writes from waiting up to the busy timeout (F109) | P3-6 |
| 2026-12-07 | `uuid` 1.29.3 (`v4`) for `processingtask` ids, already in the lock file | Python uses `str(uuid4())` | P3-6 |
| 2026-12-07 | The processing parity test checks EXIF values against `out/exif/exif.json`'s `fixed` records instead of patching F94–F99 into the processing generator | The EXIF suite already proves the values; the end-to-end test proves the plumbing (rows, markers, manual locations) | P3-6 || 2026-12-07 | `MediaProcessor::load_model` gets the task's `Session` | The auto tagger learns thresholds from feedback rows when it loads (Python opens its own session there) | P3-6 |
| 2026-12-07 | Python `json.dumps` formatting (`omoide-media::pyfmt::py_json_dumps`) for JSON columns the port writes (`taggingfeature.ram_scores`, `media.xmp_state`) | Same bytes as SQLAlchemy's `JSON` type: `", "`/`": "` separators, ASCII escapes, `repr` floats | P3-6 |
| 2026-12-08 | The chain steps after media processing that aren't ported yet (`cluster_persons` P3-8, `convert_videos` P3-9) plug into `pipeline::Followups`; a missing one is skipped with a warning and gets no task row | The scan chain works now; P3-8/P3-9 pass their task functions | P3-7 |
| 2026-12-08 | `run_scan` and `clean_missing_files` return database errors; the chain marks the task failed and clears its progress (`pipeline::mark_crashed`, `_run_task_guarded`'s handling) and stops | Python's exception ends the chain the same way; the API task runner (P3-10/P4) reuses `mark_crashed` | P3-7 |
| 2026-12-08 | XMP database glue lives in `omoide-tasks::sidecars` (`import_sidecar` write-back, `sync_sidecar` moved from the auto tagger and re-exported, `link_derivatives`); the file side stays in `omoide-media::xmp` | One loader for scan and auto tagger; the media crate stays free of the database | P3-7 |
| 2026-12-08 | `merge_similar_persons` visits its candidates in CPython's `set` iteration order (`person_clustering::py_int_set_order` emulates the hash table: 9 linear probes, perturbation, resize at 60 % fill) | Python builds the queue with `deque(set(ids))`; the order decides which pair merges first. Checked against CPython on sets of up to 60 000 ids | P3-8 |
| 2026-12-08 | The person repo functions (`merge_person_into`, `remove_person`, `rebuild_person_embedding`, …) neither commit nor check presentation mode; the tasks wrap each Python commit unit in `Session::tx`, the API (P4) checks presentation mode | One function serves the clustering task and the person endpoints; Python's `remove_person` raises 403 inside helpers, which only the API can reach in practice | P3-8 |
| 2026-12-08 | The clustering parity test compares the Chinese Whispers runs exactly and the HDBSCAN runs by ARI (≥ 0.98), on a fixture without exact duplicate embeddings; profile faces only have to belong to their person | HDBSCAN labels differ in a face or two (P2-9's PCA), k-NN ties between duplicates (F122) and profile near-ties (F123) aren't reproducible; everything after the labels is proven on CW | P3-8 |
| 2026-12-08 | `TaskError::Failed(message)` for errors Python raises inside a task (an invalid HDBSCAN selection method) | The chain marks the task failed like Python's `_run_task_guarded` | P3-8 |
| 2026-12-08 | Every P3-9 task is a plain `run_*(s, ctx, task_id, …) -> Result<(), TaskError>` on the blocking thread; the lock rule of F113 (a cancel while waiting ends the task cancelled, nothing written) applies to all of them (F125, F127) | One shape for the scheduler and API to call; Python's tasks differ only by accident here | P3-9 |
| 2026-12-08 | The geocoding parity test accepts a different place when Python's lies at exactly the coordinates of the one Rust found (F128) | cKDTree's choice among identical points follows its build-time partition, which isn't worth emulating; both names are the same distance away | P3-9 |
| 2026-12-08 | Python's `PurePath` and `shutil` semantics live in `omoide-media::pyfs` (suffix/stem by Python 3.13's rule, `==` by components and case-insensitive on Windows, `shutil.move`, `copy2`) | Conversion and export name files and compare folders exactly as Python does | P3-9 |
| 2026-12-08 | The conversion and export fixtures build their own small libraries and substitute `{LIB}`/`{DEST}` in paths, settings and failure messages; each side writes into its own copy | Moves and replacements change the library; the 342 MB processing library is too big to copy per step | P3-9 |

---

## 15. Progress log
_Newest first. One entry per implementation step (see §0.2)._

| Date | Task IDs | Summary | Tests / parity numbers | Follow-ups |
|---|---|---|---|---|
| 2026-12-08 | P3-9 | **Remaining tasks:** `omoide-tasks::duplicates` (hash generation, groups, auto handling), `blur_scores`, `organize` (events with carried custom titles, places), `conversion` (+ `omoide-media::{conversion, pyfs}`), `backfill` (face quality from thumbnails, video face timestamps from scene frames), `export` (copy/move a person's originals); repos `duplicates`, `events`. Generators `dump_{duplicates,blur,organize,conversion,backfill,export}_fixtures.py`. Findings F125–F134; fixed F125, F126, F127, F129, F130 (§16.1). Found on the way: `decode_draft_gray` decoded RAW previews in gray (Python has them loaded in RGB already); `Scrfd::detect` takes the network's channel order, so a Python BGR input is an RGB input here | Parity tests of the same names: duplicates 6 steps identical; blur 162/162 scores exact (0.66 s); organize 5 steps identical but 4 tie rows (F128), geocoding 854 rows 0.12 s, events 5–9 ms; conversion 6 steps with byte-identical MP4s (same ffmpeg); backfill quality 262 faces ≤ 1.2e-7 (12.8 s), timestamps 301/301 (5.6 s); export 4 steps identical. `omoide-tasks`/`omoide-media` unit tests green, workspace clippy green | P3-10/P4 wrap the `run_*` functions (crash → failed) and expose them (`/convert_videos`, `/backfill_*`, `/build_events`, `/geocode_places`, `/compute_blur_scores`, `/find_duplicates`, person export, `/converted` with `stream_converted`) |
| 2026-12-08 | P3-8 | **Person clustering:** `omoide-tasks::person_clustering` (batches, CW/HDBSCAN labels, trim and profile, `merge_similar_persons` in CPython set order, prototype matching, single-face pass, relationships), `omoide-db::repo::clustering` and the persons helpers (`merge_person_into`, `remove_person`, `rebuild_person_embedding`, …). `score_identification.py` (one identification score both sides run, ARI against a reference) and `dump_clustering_fixtures.py [--full]`. Findings F120–F124, F135; fixed F121 | Fixture (846 faces): CW `initial`/`rerun` identical (ARI 1.0, centroids within 2.2e-8; profile faces differ on near-ties, F123), HDBSCAN ARI 1.0/0.996. Full copy (107,420 faces, 51,865 labelled, 43 labels): CW Rust 20 errors / Python 20, 3,200 vs 3,096 persons, ARI 0.995, 5,294 s vs 9,593 s; HDBSCAN 12 / 13 errors, 731 vs 738 persons, ARI 0.969 (P2-9's PCA noise carried through the merge and matching passes), 1,490 s vs 2,612 s. `omoide-tasks` tests `clusters_matches_and_links_persons`, `cancelled_while_waiting_for_the_lock` | The merge pass dominates on large libraries (F135, L5) |
| 2026-12-08 | P3-7 | **Scan, cleanup, chain:** `omoide-tasks::scan` (`run_scan`: known media and changed sidecars, walk with hidden/thumbnail/settle filters, recovered missing media, batches on a thread pool, insert + XMP import, thumbnails, `link_derivatives`; `process_file`: size, ffprobe/EXIF date, `created_at` like `datetime.fromtimestamp(st_ctime)`, pHash and thumbnail from one decode, video pHash), `maintenance::clean_missing_files`, `pipeline` (chain with `Followups`, `mark_crashed`), `sidecars` (XMP import write-back, `sync_sidecar` moved here, `link_derivatives`); `omoide-db::repo::{scan, xmp}`, `tasks::set_total`; `thumbnails::prepare_photo_thumbnail_from`; `DecodeError::py_str` and Pillow's truncated-JPEG text; `xmp::{mtime_ns, path_key}` public. New generator `dump_scan_fixtures.py` and parity test `scan`. Fixed F113–F115, logged F116–F119. | `scan` parity test, 5 steps on 169–171 files (manifest media incl. RAW, HEIC, videos; broken/truncated JPEGs, thumbnail-looking and hidden files, unsettled file, sidecars in both naming conventions, RAW derivatives by stem and `DerivedFrom`): `media` rows (all columns but `inserted_at`), `exifdata`, `tag`, `mediataglink`, task rows and failures identical; 167–169 thumbnails byte-identical. Rust initial scan 4.9 s. `omoide-tasks` tests `chain` (chain rows, cleanup flag/recover/delete, cancel while waiting for the lock) and unit tests. thumbnails/decode/phash/raw/xmp/exif parity tests still green; `processing` parity test still 0 differences (core/faces/full/forced/for_media). Workspace clippy green. | P3-8/P3-9 pass their tasks as `Followups`; P3-10's scheduler and the P4 task runner use `pipeline::mark_crashed`. No fixture runs a scan with `write_xmp_sidecars: true` (sidecar export of every known media) |
| 2026-12-07 | P3-6 (part 2), P2-4 | **Faces and auto tagging:** `omoide-tasks::processors::faces` (sampling of video frames, prescale, padded retry + merge, confidence/size/sharpness filters, thumbnails, faces + embeddings per scene in one transaction, re-run dedupe, `reset_for_media`) and `processors::auto_tagger` (`TagDetector` from settings + feedback, `get_tagging_vectors` with the `TaggingFeature` cache and center-mode reuse of the search embedding, RAM++ score cache, `apply_tag_predictions`, `sync_sidecar`); new `omoide-db::repo::tagging`; `face_thumbnail_jpeg`; `py_json_dumps`; `load_model` takes the session. Generator gained the `faces` run. Fixed F111, logged F112. | `processing` parity test, runs core/faces/full/forced EXIF/for_media: 0 differences. faces: 1051 faces, boxes exact, detection scores/frontality equal, embeddings cosine ≥ 0.999995; full: 191 tag links equal (score deviation ≤ 1.5e-7), 152 tagging features (cosine 1.000000). Rust vs Python: core 21.3/22.0 s, faces 206.9/237.0 s, full 224.3/220.6 s. `omoide-tasks` `tagging` test (manual tags and rejections kept, new tags, sidecar opt-in, no-op rerun), `pyfmt` JSON test. Workspace clippy green. | No fixture face crop is ≥ 320 px wide: add a Pillow reference for a downscaled face thumbnail. RAM++ (hybrid backend) runs only in P2-6's model tests, not end to end |
| 2026-12-07 | P3-6 (part 1) | **Processing pipeline:** new `omoide-db::repo` (media incl. `delete_record`, tasks, exif, scenes, embeddings, faces, persons `auto_select_profile_face`) and `omoide-tasks` (`Session`, task progress/failure state, heavy-write lock, `MediaProcessor` trait, `Registry`, `run_media_processing` / `run_single_processor` / `run_processors_for_media` with prefetch, missing marks, error recording, cancellation) with the EXIF (DB glue: marker row, kept manual location), blur and embedding processors. Generator `dump_processing_fixtures.py` (library of the 158 manifest files + broken/truncated/corrupted/missing cases, Python scan, then `core` / `full` / forced `exif` / `run_processors_for_media` runs). Fixed F105–F108, logged F109–F110. | `processing` parity test: core run (exif+blur+embeddings, 162 media, 42 scenes, 158 embeddings), forced EXIF run and `run_processors_for_media`: 0 differences; embeddings cosine 1.000000 (photos, videos, scenes), blur exact (videos too), task rows equal (forced total per F108). Rust 20.5 s vs Python 16.6 s for the core run. `omoide-tasks` tests: failures/missing/unidentified, cancel while waiting for the lock; `omoide-db` tests: profile fallback (F105), `delete_record` references; unit tests for state, lock, suffixes, registry order. Workspace fmt/clippy green. | Faces processor (P2-4 rest: thumbnails, sharpness filter, DB writes, video frame sampling) and auto tagger (TagDetector, TaggingFeature cache, `apply_tag_predictions`) against the `full` run |
| 2026-12-07 | P3-5b | **Geotag writes:** new `omoide-media::geotag` (`gps_target`, `decimal_to_dms`, `update_exif_gps` with lossless JPEG/WebP/PNG EXIF edits and the sidecar for everything else, `write_block_reason`); `ImageExif::inner`. Generator `dump_geotag_fixtures.py` (7 manifest files incl. Sony exports, the Ricoh JPEG with maker note and an ARW, plus generated PNG/WebP/GIF/TIFF/BMP/HEIC; 3 coordinate pairs; `_write_block_reason` cases) and parity test `tests/geotag.rs`. Fixed F103, logged F104 | 4 unit tests. Parity: **45 cases, 0 differences** (GPS rationals and refs identical to Python, 486 original EXIF fields preserved, JPEG scan data identical, PNG/WebP pixels equal Python's output, sidecars identical to the fixed reference); 5/5 block-reason messages identical | P3-6 processors; the geotag API endpoints with P4 |
| 2026-12-07 | P3-5 follow-up | **Fixes and RAW samples** (user: keep non-favorites' ratings, fix bad EXIF values, RAW samples from own cameras). Fixed F98 (bad EXIF value drops only its field), F99 (RAW EXIF from the container), F100 (XMP rating of non-favorites), extended F94 to space padding. RAW: `add_raw_samples.py` (5 RAW + 1 JPEG into `media/raw/`, manifest), `dump_raw_fixtures.py` + parity test `tests/raw.rs`, `decode::embedded_jpeg` (LibRaw's embedded JPEG via TIFF walk, `raw_orientation` through LibRaw's `flip`), RAW previews skip `draft` like Python (F102). `dump_phash_gray.py` opens RAW like `app/raw.py`. Regenerated frames/phash/blur/thumbnails/exif/xmp references | RAW: **5/5 embedded JPEGs byte-identical to LibRaw**, orientation equal. Decode **153/153 frames bit-identical**, phash 153/153, blur exact, thumbnails **328/328** byte-identical, EXIF **178 records** / XMP **131 cases** 0 differences, video, CLIP, faces pass. 1 new decode + 1 EXIF unit test | P3-5b, P3-6; CLIP/faces references don't include the RAW items yet (pixels are covered by decode parity) |
| 2026-12-07 | P3-5 | **EXIF and XMP:** new `omoide-media::exif` (image EXIF via kamadak-exif with Pillow `getexif()` semantics, `_to_decimal`, ISO 6709 and container dates for videos, `_read_exif_datetime`, `_parse_video_creation_time`), `omoide-media::xmp` (ElementTree-compatible parse/serialize, `read_tree`, `values`, `coordinate`, `_set`, `import_sidecar`, `export_sidecar`, `write_gps_sidecar`, `link_derivatives`) and `pyfmt::py_repr_f64`. Generators `dump_exif_fixtures.py` (manifest + 13 crafted image extras via piexif + 4 ffmpeg MP4s; `fixed` block with F94–F97 patched into Python) and `dump_xmp_fixtures.py` (round trips, `values`, `coordinate`, import sequences with fixed mtimes, exports onto fresh/Adobe/malformed/read-only sidecars, RAW GPS, derivative linking); parity tests `tests/exif.rs`, `tests/xmp.rs`. Fixed F94–F97 (§16.1), logged F98–F101 | 4 EXIF + 11 XMP unit tests (the module tests of `test_xmp.py`). Parity: **EXIF 169 records, 0 differences**; **XMP 131 cases, 0 differences** (20 ET round trips byte-identical, sidecar bytes and `xmp_state` stamps identical) | P3-5b geotag file writes; P3-6 EXIF processor DB glue and scan import; remaining `test_xmp.py` tests (scan, API, migration) with P3-6/P4 |
| 2026-12-07 | P3-3 | **Thumbnails:** new `omoide-media::thumbnails` (folder rotation, photo thumbnails per Pillow mode, Pillow-default JPEG encode with `COM` carry-over, `save_thumbnail_image`, `generate_thumbnail` for photos and videos, `save_scene_thumbnail` for `SaveThumb`). `omoide_ml::pillow`: `resize_u8_box`, `reduce_u8`, `resize_u16_box`, accumulated NEAREST. `decode.rs`: `decode_jpeg_cmyk`/`cmyk_internal_to_rgb` (resize in CMYK like Pillow), 16-bit LA → high bytes (F93). New generator `dump_thumbnail_fixtures.py` (isolated; scan + generate paths for every manifest item plus 9 generated extras, a `fixed` Python reference for F90/F91, rotation sequence) and parity test `tests/thumbnails.rs`. Fixed F89–F91 (§16.1), logged F92–F93. Also: commit `2382465` had been written with CRLF line endings by a Python edit; rewritten with LF before pushing | 6 new thumbnail unit tests + 1 Pillow test. Parity: **316/316 thumbnails byte-identical** (153 manifest items incl. GIF/video via ffmpeg, RGBA/LA/`1`/CMYK/`P`/`I;16`, JPEG comment, EXIF 6), relative paths identical. Re-ran clip, decode, phash, blur parity after the Pillow changes: all pass | P3-5 EXIF/XMP; P2-4 face thumbnails through `get_thumb_folder` |
| 2026-12-07 | P3-4 (fix) | **Bugs are fixed, not replicated** (new §0.4 rule, §14). Fixed F84 (`frame_sample_timestamps` drops the end sample that never decoded) and F85 (scene detector measures `min_scene_len` from frame 0) in `omoide-media::video`; new §16.1 lists fixes done during the rebuild. `dump_video_fixtures.py` now also writes a `fixed` block (Python with the F85 detector patched); `tests/video.rs` compares scenes against it | omoide-media video unit tests 8/8 (detector test rewritten for the fix). Video parity: scenes identical to the fixed reference (equal to unfixed Python on all 5 fixture videos), `split_by_frames` 122/122 frames + thumbnails identical, phash 40/40 | Review the still-replicated bugs listed in §16.1 when their modules are touched |
| 2026-12-07 | P3-4 | **Scenes and video frames:** `omoide-media::video`: `container_info`/`video_frame_info` (OpenCV header rules from ffprobe), `detect_scenes_from_keyframes` (streamed 160×90 gray + `showinfo`, killed after `120 + duration` s), `detect_scenes_full_decode` (PySceneDetect `HistogramDetector` replica over ffmpeg PPM frames), `detect_video_scenes`, `limit_scene_results`, `frame_sample_timestamps`, `extract_frames_at` (batched + retried JPEG grabs, `scene_thumbnail_jpeg`, `SaveThumb`), `split_by_scenes`, `split_by_frames`, `split_video`, `video_perceptual_hash`/`video_sample_hashes`. `process::run_silent_bytes`, `decode::decode_jpeg_color`. New generator `scripts/rust_port/dump_video_fixtures.py` (isolated) → `out/video/`; new parity test `tests/video.rs`. `serde_json` `float_roundtrip` (F88). Findings F84–F88. | 8 new unit tests (32 in omoide-media). On all 5 fixture videos: frame info, keyframe scenes, full-decode scenes (skip 0/2: 0.4–6.5 s per video), `detect_video_scenes`, `split_video` **identical**; `_split_by_frames` 122/122 frames bit-identical, 122/122 thumbnails byte-identical; video phash 40/40 samples and 5/5 hashes identical. Re-ran phash, decode, blur, cluster, geocode, faces, ffmpeg parity after `float_roundtrip`: all pass | P3-3 thumbnails (`get_thumb_folder` behind `SaveThumb`); manual scene frame (`extract_scene_frame_and_thumbnail`) with the API in P4 |
| 2026-12-07 | P3-2 | **Image decoding:** `omoide-media::decode` (`open_image`: content sniffing like Pillow, RAW by suffix → rawler preview; JPEG via turbojpeg with Pillow's `draft` scale rule, gray → `L`, CMYK with `CMYK;I` + `cmyk2rgb`; orientation from EXIF (lenient) with Pillow's XMP `tiff:Orientation` fallback for JPEG/PNG/WebP; `exif_transpose`; `pillow_convert_rgb`), `heif` (runtime libheif: primary image, default options + `convert_hdr_to_8bit`, interleaved RGB/RGBA, transforms applied, orientation 1), `frames` (`processing_size`, `fit_processing_size`, `load_photo_scene`). New parity test `tests/decode.rs`; `tests/phash.rs` end to end now uses the new decoder. Findings F81–F83. | 16 unit tests. Photo frames vs `out/frames`: **147/147 bit-identical** (JPEG incl. half-scale draft, gray JPEG, orientations 1–8, HEIC via pillow-heif's libheif 1.23.6, PNG RGB/RGBA/P/I;16, GIF), sizes/orientations equal, 8/8 gray planes equal. phash end to end: 147/147 equal, 0 skipped (P2-7 had 4 JPEG mismatches with the `image` crate and skipped HEIC) | RAW unverified (R14, F81); Docker libheif version (F82) |
| 2026-12-07 | P3-1 | **omoide-media (first modules):** `process` (`run_silent`: `CREATE_NO_WINDOW`, both pipes drained on threads, kill on timeout, lossy UTF-8), `ffmpeg` (`FFMPEG_RELEASES`, `_select_release` incl. `OMOIDE_BUILD_FLAVOR=gpu` for the marker file, `_find_existing_ffmpeg`, CPython-style `which`, `_locate_binary`, download + zip/tar.xz extract, injected dirs), `probe` (`_ffprobe_json` incl. the Windows `file:` URL retry), `accel` (encoder/hwaccel parsing, 16×16 probe, per-flag cache). New generator `scripts/rust_port/dump_ffmpeg_fixtures.py` (isolated). Findings F78–F80. | 10 unit tests (release selection, custom path file/dir, locate, zip + tar.xz extract, parsers, `file:` quoting, spawn error). `parity --test ffmpeg` on the dev box: path `C:infmpeg.EXE`, 219 encoders, 6 hwaccels, accel choice (none: F80) and all 5 ffprobe JSONs identical to Python | P3-4 (frame grabbing, scene detection) builds on it; F80 fix later |
| 2026-12-07 | P2-0 (TensorRT) | **TensorRT in the GPU flavor:** smoke image installs TensorRT 10.14 (CUDA 13.0 build), persists ort's download cache (volume) and preinstalls the toolchain components; models mount read-write for the engine cache. `omoide-ml::session`: TensorRT first, `SessionOptions`/`DimRange` + `create_session_with`, `onnx_proto::graph_inputs` (reads graph input shapes without loading weights), TensorRT profiles/engine cache/timing cache, retry without TensorRT. `Scrfd::new` passes `det_size`, `RamTagger::new` the `label_embed` row range. `tests/session.rs` now covers CLIP visual, ArcFace, SCRFD and RAM++ (all labels + a subset) on CPU vs GPU. Findings F76, F77. | 4 profile unit tests. Docker (RTX 3060), providers `[Tensorrt, CUDA, CPU]`, all pass: cosine vs CPU CLIP 0.9999996, ArcFace 0.9999999, SCRFD 0.9999956; RAM++ max score diff 2.4e-4. First load (engine build) 8–37 s, cached 0.3–2.9 s (RAM++ 9 s). Debug test build, ms/run: CLIP 27 → 2.8, ArcFace 56 → 3.6, SCRFD 44 → 7.6 (CPU → TensorRT). Windows DirectML: same tests pass (RAM++ diff 1.8e-3, F74). | P6-2 Dockerfile with TensorRT and `cp -L` (F77); §13.1 L1 (TensorRT fp16) |
| 2026-12-07 | P2-0 | **CUDA Docker smoke test:** new `rust/tools/gpu-smoke/` (`Dockerfile`: CUDA 13.0.2 cuDNN runtime on Ubuntu 24.04 + Rust 1.99.1; `run.sh`: bind-mounts `rust/` and the model cache read-only, target/registry in named volumes, runs `tests/session.rs` with `--features cuda,tensorrt`). `tests/session.rs` now logs the requested providers, registration warnings (`tracing-subscriber` dev-dependency, `RUST_LOG`) and ms/run over 10 runs. Finding F75. | RTX 3060, host driver 610.62 (CUDA 13.3), Docker 29.5.2 with the NVIDIA runtime. Requested `[CUDA, Tensorrt, CPU]`, session `['CUDAExecutionProvider', 'CPUExecutionProvider']`, cosine(CPU, CUDA) > 0.9999 on XLM-R B-32 visual. Steady state (debug test build): CPU 25 ms/run, CUDA 3.8 ms/run. | P6-2: decide on the `tensorrt` feature (F75); compare RAM++ on CUDA vs CPU (F74) once a GPU parity run exists; update MSVC on the dev box (F47) |
| 2026-12-06 | P2-12 | **Tagging accuracy gate:** `tests/tagging_eval.rs` runs the `scripts/evaluate_tagging.py` protocol on the tagging lab (COCO128 pilot split from `default_rng(90427)`, plus the 139-image COCO2017 validation sample) with the Rust CLIP encoder (XLM-R B-32), tag views, legacy prompts, RAM++ fp16 and the Rust calibration. New `scripts/rust_port/dump_ram_lab_cpu.py` (isolated) scores RAM++ in Python on CPU. `parity` gets `turbojpeg` as a dev-dependency (first use of the F65 decoder). Findings F73–F74. Face identification moved to P3-8. | Harness on Python's stored scores: 0 mismatches against the validation report and the current rows of the pilot report. Rust vs Python scores: CLIP max diff 7.8e-7 (all 3 view modes and legacy), RAM++ vs Python CPU **0**. Holdout metrics, all 10 configurations × 2 protocols: **identical** (e.g. validation ram-hybrid-calibrated F1 0.7666, descriptions-center-calibrated 0.5777). Rust scoring time on CPU: CLIP 5.8 / 6.7 / 22.0 s (center/full/multi, 267 images), RAM++ 130 s. | P3 next (P2-0 waits for Docker) |
| 2026-12-06 | P2-11 | **omoide-ml::geocode:** `Geocoder::shared()` (embedded dataset, parsed once), `search`/`search_many` (degree-space euclidean, k-d tree with per-node splits, lowest-row ties), CSV parser for custom files. Dataset vendored with attribution (`crates/omoide-ml/data/README.md`). The dumper's geocode section now keeps the query (`"query": [lat, lon]`; before, the result's matched coordinates overwrote it). It was re-run on the isolated profile copy (bootstrap.yaml still 293 bytes). Workspace dependency `reverse_geocoder` removed. | `tests/geocode.rs`: 734 coordinates (566 from the dev profile + grid + landmarks), **0 mismatches**, 0.1 ms. Unit tests: tie rule and degree metric, tree vs brute force on 400 points, embedded dataset (144,563 rows). | P2-12 accuracy gate next |
| 2026-12-06 | P2-10 | **omoide-ml::cluster:** `rng` (numpy SeedSequence/PCG64/`Generator.shuffle`), `cw` (sklearn brute cosine k-NN via nalgebra GEMM in threaded row chunks, networkx-ordered graph, CW iterations, `trim_clusters_by_centroid_similarity`), `prototypes` (`compute_person_prototypes`, `prototype_count`, `matching_threshold`, `match_chunk`, `pool_video_tracks`), `group_faces_by_cluster`. New `scripts/rust_port/dump_matching_fixture.py` (runs `compute_person_prototypes` from its source text, no `app` import) writes `real_faces/matching.json`. | `tests/cluster.rs`: Chinese Whispers ARI **1.00000** (813 vs 813 clusters, noise 0.07 % both), prototypes 51 persons min cosine 1.000000, matching 1453 faces **0 differ** (682 assigned). Unit tests: PCG64/SeedSequence/shuffle vs numpy streams, matching rules, track pooling, prototype modes. | P2-11 geocoding next; DB side of clustering in P3-8 |
| 2026-12-06 | P2-9 | **omoide-ml::cluster:** `hdbscan` (port of hdbscan 0.8.41 `_hdbscan_prims_kdtree` + `_tree_to_labels`, see §5.6), `pca` (sklearn 1.9 `"auto"` solver choice; randomized solver replicated via `LegacyRandomState` = numpy MT19937 + `legacy_gauss`), `normalize_rows` (numpy float32 `linalg.norm`), `hdbscan_input`, `cluster_embeddings_hdbscan`/`run_attempts` (clipping, membership demotion, fallback score, relaxation), `summarize_labels`. Python sources read from the hdbscan 0.8.41 sdist (scratch, not vendored). | `tests/cluster.rs`: synthetic 200/2000/10000 identical labels and probabilities on Python's input and end to end; normalize+PCA bit-equal on synthetic, max 1.8e-5 on `real_faces`. `real_faces` ARI 0.98891 both on Python's input and end to end (the stable-sort result Python itself gives). 10k points 5.4 s. Unit tests: RNG stream and Gaussians vs numpy, solver choice, PCA axis, blobs, numpy sum. | P2-10 Chinese Whispers/prototypes/matching next |
| 2026-12-06 | P2-8 | **omoide-ml::cv:** `resize_area` (`computeResizeAreaTab` float weights, `resizeAreaFast_` incl. the 2×2 vector rounding and `sum*(1/area)` for other factors), `cvt_rgb2gray` (15-bit), `clahe` (OpenCV tile histograms, clip + residual redistribution, float LUT interpolation, REFLECT_101 padding), `laplacian` (ksize 1), numpy pairwise `np_var_f32`/`np_var_f64`. **omoide-ml::blur:** `laplacian_score`, frame sampling (`[::len//5][:5]`), median, `task_score` (the task's no-CLAHE metric). | `cv::tests::blur_primitives_match_opencv`: 18 OpenCV 4.11 / numpy 2.5 reference hashes and values. `blur::tests` (task score vs Python, sampling, median). `tests/blur.rs`: 147 RGB frames 146 bit-equal + 1 at 1e-16 relative; 8 gray planes bit-equal. faces parity re-run unchanged. | P2-9 HDBSCAN next |
| 2026-12-06 | P2-7 | **omoide-ml::phash:** Pillow `convert("L")` rules (L24 luma, alpha ignored, `I;16` clipped at 255, 16-bit RGB high bytes), LANCZOS added to `pillow` (signed `-3 <= x < 3` window like Pillow), even/odd DCT-II, median bits, hex/Hamming, video `video_sample_timestamps` (numpy `linspace` semantics) and `majority_hash`. New `scripts/rust_port/dump_phash_gray.py` (no `app` import) exports Pillow's L planes; its hashes equal the app's for all 147 images. | `tests/phash.rs`: hash math on Pillow's L **147/147 exact**. End to end with the `image` crate: all non-JPEG exact; 4 of 138 JPEGs 2 bits off (decoder). A scratch `turbojpeg` build decodes 138/138 JPEGs with luma identical to Pillow. 5 phash unit tests; CLIP parity re-run still exact. | P3-2 JPEG via turbojpeg; P3-4 video frames; P2-8 blur next |
| 2026-12-06 | P2-6 | **omoide-ml::tagging:** port of `app/tagging.py`, `tagging_presets.py` (generated) and the scoring half of `tagging_features.py`/`tagging_service.py`: `sanitize_custom_tag_list`, `tag_descriptions`, `build_tag_vector_map`, `fit_tag_threshold`, `calibrate_tag_thresholds`, `aggregate_tag_scores`, `make_tag_views` (ImageOps.pad/contain), `TagDetector` with the threshold precedence, hybrid RAM aliasing/thresholds. The dumper now also exports the stored search embeddings of the reference media (center mode scores those, F63). | 15 ported Python tests (`test_tagging.py`, `test_tag_detection.py`), 28 omoide-ml lib tests pass. `tests/tagging.rs`: view sizes 0 mismatches (3 modes × 40 frames), tag matrix min row cosine 1.0000000, thresholds identical; CLIP 116 media max score diff 1.5e-7, hybrid 116 media max diff 1.3e-7, 0 source mismatches, 0 media with a different tag set. | P3: DB side of tagging; P2-7 phash next |
| 2026-12-06 | P2-5 | **omoide-ml::ram:** `RamTagger` (casefolded tag list, `loadtxt` thresholds, mmapped embeddings with Python's reshape, `label_embed` rank, signature, `predict` with exact Pillow BILINEAR 384²), `ram::models` (pinned files, `.complete` marker compatible with Python's JSON and `st_mtime_ns`, verified streaming download with size cap, status state with Python's key order, background preparation worker, custom-path status). `download::http_client_with_socket_timeout`. **Pillow port fix:** the vertical pass runs first when the height shrinks more than twice as much as the width (F61; CLIP's aspect-preserving resizes never hit it, RAM's square resize of portrait frames did). Findings F61–F62. | `tests/ram.rs` (CPU): Python's marker validates without hashing; signature/tag count/rank identical; 147 frames × 4585 tags: max abs diff **0**, thresholded sets identical. Before the fix: 3 portrait face crops off by up to 0.03. CLIP parity re-run: still max diff 0 / cosine 1.0. `pillow::tests::vertical_pass_first` (3 Pillow 13 hashes), ram unit tests (marker JSON, status shapes, splitlines/casefold). | P2-6 tagging next |
| 2026-12-06 | P2-2, P2-3 (P2-4 partial) | **omoide-ml::cv:** bit-exact OpenCV 4.11 `resize` (INTER_LINEAR fixed point with the SIMD rounding; exact 2× → INTER_AREA), `warpAffine` (bilinear, constant border), `copyMakeBorder`. **omoide-ml::faces:** `ensure_pack` (InsightFace zip download + extraction), `Scrfd` (letterbox, anchors, decode, stable sort, +1 NMS), `align` (skimage Umeyama, `norm_crop`), `ArcFace` (mean/std from the first graph node names via the new `onnx_proto`), `FaceAnalyzer` (detector swap, flip-TTA, padded retry), `merge_faces`, `needs_padded_retry`, `estimate_frontality`, `crop_with_margin_bounds`. Parity helpers `models_dir`/`cosine` moved to the parity lib; `html-escape` dropped from the workspace. Findings F55–F60. | `tests/faces.rs` (CPU), buffalo_l / buffalo_s on 147 frames: raw detections 707 / 519 with **0** count mismatches, min IoU **1.00000**, max kps diff 0.0001 px, max score diff 1.2e-7; aligned crops 394 of 8.87M pixels differ (max 4); ArcFace min cosine 0.999993 (feat, flip) / 0.999996 (final); frontality diff ≤ 1e-16; processor flow (analyze + padded retry + merge): retry decision identical on all frames, 707 / 519 faces, IoU 1.0, cosine ≥ 0.999995, crop shapes identical. `cv::tests::matches_opencv`: 11 cv2 output hashes identical. `tests/model_download.rs`: fresh buffalo_s download == the Python-installed files (SHA-256). | P2-4 rest (filters, thumbnails, DB, video) with P2-8/P3 |
| 2026-12-06 | P2-1 | **omoide-ml::clip:** `ensure_model_files` (HF listing filter, `.complete` marker, 8 parallel `.part` downloads), `ClipEncoder` (config, preprocess, tokenizer with truncation/fixed padding and the HF pad id, int32/int64 ids, item-by-item runs for fixed batch 1, L2 normalize), global `get_clip_encoder`/`reset_clip_encoder`. **omoide-ml::pillow:** bit-exact Pillow resize (bicubic/bilinear; nearest approximate, F53). **clip::text:** exact `html.unescape` + `str.split` port. **omoide-ml::download:** blocking HTTP client, `get_json`, `download_file`, `run_parallel`. New `scripts/rust_port/gen_html_entities.py`, parity test `tools/parity/tests/clip.rs`. Findings F50–F54. | Parity (CPU, release, `load-dynamic`), each of ViT-B-32 / XLM-R Base ViT-B-32 / ViT-L-14 / XLM-R Large ViT-H-14 on 147 frames and 368 texts: cleaned texts 368/368 identical, tokens 368/368 identical, preprocess tensor max abs diff **0**, image and text min cosine **1.000000**; 252 s total. Unit tests: Pillow 13 references (values + SHA-256 of 37×23 RGB down/up), 21 CPython `html.unescape` cases. | Embedding-extractor processor (P3); prewarm at startup (P4) |
| 2026-12-06 | P2-0 (partial) | **omoide-ml::session:** `resolve_providers` (Python's GPU priority, filtered by what the linked ONNX Runtime has, cached per `prefer_gpu`), `create_session` (per-provider registration, DirectML without memory patterns/parallel execution, CPU fallback, Python's `Loaded <dir>/<file> with providers [...]` log), `OnnxSession::{inputs, outputs, input_meta, providers}`. EP crate features + `load-dynamic`. | `tests/session.rs` on the default CLIP image model (XLM-R Base ViT-B-32, from the dev profile's model cache): CPU session → `[1, 512]`; DirectML session registers `['DmlExecutionProvider', 'CPUExecutionProvider']` (same as Python) and matches CPU with cosine > 0.9999. Run with `--features directml,load-dynamic` + `ORT_DYLIB_PATH` = venv `onnxruntime-directml` 1.24.4 (F47). | CUDA Docker smoke test; update MSVC on the dev box (F47) |
| 2026-12-06 | P1-3 | **omoide-types:** new `scripts/rust_port/gen_types.py` generates `src/generated.rs` (131 structs/enums: field order, `Option`s, pydantic defaults, inline enums, const discriminators, untagged unions) and the test dispatch table from openapi.json; settings re-exported from `omoide-config`; hand-written `extra.rs` (responses of the 46 operations without a response model, from the Python handlers), `PyDateTime`, `CursorPage<T>`, `ErrorDetail`. `export_openapi.py` no longer sorts keys (openapi.json re-exported: same content, declaration order). Findings F34–F46. | `tests/recorded_responses.rs`: 171/171 recorded JSON responses (2xx, 4xx, 422) deserialize and re-serialize to identical JSON, with key order for typed operations (except SQLModel table rows, F35); 41/41 recorded request bodies deserialize and keep every sent key; 15 text/binary responses skipped. Builds and clippy-clean for wasm32 (no tracing-subscriber pulled in). | Request bodies are strict serde (F42); computed config paths are server-side only (F43); Phase 2/3/5 can start |
| 2026-12-06 | P1-5, P1-6 | **Migrations:** all 18 Alembic revisions ported (`omoide-db::migrations`: exact SQLAlchemy DDL, inspector checks, `alembic_version` bookkeeping, `run_migrations[_to]`, `prepare_database`); §6.3 rewritten, Q2 decided (port), R6 closed. New `scripts/rust_port/dump_migration_fixtures.py` (copy of the dev DB before/after Python's upgrade + row counts + KNN reference, gitignored). **Logging:** `omoide_config::logging` (Python format, stdout + rotating `<data_dir>/logs/omoide.log`, re-targetable, panic hook). New §16 findings log (F1–F33) and rule §0.2.7. Dropped sqlx `migrate`. | Fresh DB schema byte-identical to `alembic_head_full.sql`; 18/18 start revisions upgrade to the identical schema with correct data steps; real dev DB copy (`c5d6e7f8a9b0`, drifted, 9052 rows in 42 tables) upgraded by Rust == by Python (schema text + all rows); 15/15 KNN queries (media/face/person) identical ids and distances (< 1e-6). Logging: format, rotation (size + backup count), re-target, panic and e2e tests pass. Workspace fmt/clippy green. | P1-3 (types); scene KNN unverified (F28) |
| 2026-12-06 | P1-2, P1-4 | **omoide-config:** 1:1 port of `app/config/` (schema, lax pydantic validation, presets, env overrides, bootstrap/profiles, paths, media-dir checks, legacy model migration) behind a `RuntimeEnv` (no global env reads). New `scripts/rust_port/dump_config_fixtures.py` records the Python behavior for 55 synthetic YAML cases + 39 env-coercion cases into `rust/crates/omoide-config/tests/data/config_cases.json` (committed, no personal data) and the real dev-profile config into the gitignored fixtures. §8.1 corrected (clip fallback only for convnext, preset semantics, env values are persisted, `OMOIDE_SCAN__VIDEO_SUFFIXES` never worked). **omoide-db:** pool with Python's pragmas, static sqlite-vec via `sqlite3_auto_extension`, `ensure_vec_tables` with Python's exact DDL, `vectors` (blob/JSON decode, `distance_to_similarity`). | config: 34 accepted + 21 rejected synthetic cases identical to Python (saved YAML tree, `GET /api/config` body, accept/reject), 39/39 coercions, first-start seed identical, real dev config identical, save/load is a fixed point after one cycle. db: `vec_version()` = v0.1.9 on every pooled connection, pragmas wal/NORMAL/fk/30 s, KNN over LE f32 blobs. Workspace fmt/clippy (native + wasm32) green. | P1-3 (types), P1-5 (migrations + reading a Python DB copy, R6), P1-6 (logging) |
| 2026-12-06 | P0-3, P0-5, P1-1 | **API recordings:** `record_api.py` (TestClient on a copy of the dev profile, prep/read/write/destructive phases, `{{ROOT}}` scrubbing). **Parity fixtures:** `dump_parity_fixtures.py` over 116 real images + synthetic media (EXIF orientations, GPS, alpha/16-bit/gray, HEIC, blur, faces, GIF) + 5 videos; all CLIP models were downloaded into the shared models dir by the script. Found: HDBSCAN's DBCV scoring never runs in Python (pandas missing), see §5.6. **Workspace:** `rust/` with all crates, pinned toolchain, `.github/workflows/rust.yml` (fmt/clippy/test on 3 OSes + wasm32 clippy). | API: 186 recordings, 121/137 operations (15 skipped by design: pickers/desktop/external; `DELETE /api/media/{id}/scenes/{scene_id}` not recorded), 0 5xx, traversal `/thumbnails/..%2F..%2Fconfig.yaml` → 404. Fixtures (392 MB, gitignored): frames 147, phash 152, blur 147, scenes 5 videos, geocode 734, CLIP 4 models × 147 images × 368 texts, faces buffalo_l 707 / buffalo_s 519 faces on 147 frames, RAM++ 147 × 4585 tags, tagging clip/hybrid 116 media, clustering 4 cases (real 1453 faces → 29 clusters; synthetic 200/2000/10000) + Chinese Whispers labels + 51 person prototypes. bootstrap.yaml unchanged (293 bytes) after every run. | Record `DELETE scenes` once a scene fixture exists; RAW samples (R14) |
| 2026-12-06 | P0-1, P0-2, P0-4, P0-6 | **Pins:** crates.io check plus `cargo generate-lockfile` resolution of the backend/desktop and web sets in scratch projects (§4.0); inspected ort-sys rc.15's prebuilt matrix (CUDA 13 only, no Intel Mac). **OpenAPI:** added `scripts/rust_port/_isolate.py` (safe import of `app`) and `export_openapi.py` → `docs/rust-port/openapi.json`. **Schema:** `dump_baseline_schema.py` → `docs/rust-port/schema/{baseline.sql, alembic_head_full.sql, HEAD}`; corrected head to `f0a1b2c3d4e5`; found schema drift (§6.1). **Inventory:** env vars → §8.1, localStorage + runtimeConfig → §9.1. Fixed the plan's `/api/person/{id}/media` method (POST). | OpenAPI: 121 paths / 137 operations / 152 schemas, 46 operations untyped. Schema: 90 objects at head, 65 in baseline. Compare: default-profile DB copy 8 differences (older revision + drift), Full-profile DB copy 0 differences. The real `bootstrap.yaml` and DB files were confirmed unmodified (timestamps). | P0-3 (API recordings) and P0-5 (parity fixtures) next; both need a copied profile with real media + models |

---

## 16. Findings log
_Everything noticed while porting: Python bugs and accidental behavior, Rust/Python differences, plan corrections, cleanups. Append-only; newest at the bottom; IDs are never reused. Kinds: **bug** (Python misbehaves), **quirk** (surprising but working Python behavior), **diff** (Rust intentionally or acceptedly behaves differently), **plan** (plan was wrong), **cleanup** (something tidied up), **hazard** (risk to user data or the dev setup)._

_Rust handling: **replicate** (same behavior, per §0.4), **fixed** (bug not carried over, listed in §16.1), **differs** (see the description), **n/a**. "Later" lists what to reconsider in the optimization phase / after cutover._

| ID | Date | Kind | Finding | Where | Rust handling | Later |
|---|---|---|---|---|---|---|
| F1 | 2026-12-06 | plan | Alembic head was wrong in the plan; it is `f0a1b2c3d4e5` | `alembic/versions` | n/a (plan fixed, P0-4) | |
| F2 | 2026-12-06 | quirk | Schema drift: tables created by `SQLModel.metadata.create_all` in older DBs have no column DEFAULTs and no `ON DELETE CASCADE`; migrated DBs have them | real DB copies vs fresh head (P0-4) | Rules in §6.1: write every column, delete dependents explicitly, check schema by columns | Normalize the schema with a migration after cutover |
| F3 | 2026-12-06 | plan | `/api/person/{id}/media` is `POST`, the plan said otherwise | `api/person/appearances.py` | n/a (plan fixed, P0-6) | |
| F4 | 2026-12-06 | bug | `VITE_GROUP_FACES_BY_VIDEO` is read by the frontend but never injected by the backend, so it is always the default `true` | `frontend/src/config.ts`, `main.py` runtimeConfig | replicate (constant `true`) | Drop the flag or inject it |
| F5 | 2026-12-06 | hazard | Importing `app` (even in a one-liner) with the active profile's drive unmounted makes `get_user_data_path()` fall back and **rewrite `bootstrap.yaml`** (`active_profile` → default) | `config/profiles.py` | replicate (real app behavior); Rust tests/tools use `RuntimeEnv::isolated`, so they can never touch the real file | Ask before rewriting the bootstrap, or don't persist the fallback |
| F6 | 2026-12-06 | bug | HDBSCAN attempts are meant to be scored with DBCV (`relative_validity_`), but hdbscan needs pandas for it, which Omoide doesn't ship: it always raises and the fallback `mean(prob[non-noise]) - noise_ratio` is used | `tasks/clustering_algorithms.py` ~l.280 | replicate: fallback score only | Decide whether DBCV is wanted (changes which attempt wins) |
| F7 | 2026-12-06 | bug | `OMOIDE_SCAN__VIDEO_SUFFIXES` (documented in `omoide.env.example`) never works: override keys are lowercased, the fields are `VIDEO_SUFFIXES`/`IMAGE_SUFFIXES` | `config/__init__.py::_apply_env_overrides` | replicate | Accept case-insensitive keys or fix the docs |
| F8 | 2026-12-06 | quirk | A named face preset (not `custom`) present in config.yaml **overwrites** explicitly set face-recognition values; a missing preset is inferred within `isclose` tolerance, gets saved, and then snaps near-matching values to the exact preset values on the next load | `config/schema.py::FaceRecognitionSettings.model_post_init` | replicate | |
| F9 | 2026-12-06 | quirk | The declared preset default `loose` never takes effect: the field defaults don't match any preset, so a fresh config infers `custom` | same | replicate | Make defaults equal a preset |
| F10 | 2026-12-06 | quirk | `media_dirs` coercion uses Python truthiness: `read_only: 'false'` means **read-only**; `{path: '', value: ''}` becomes `.` | `GeneralSettings._coerce_media_dirs` | replicate | Use real bool parsing |
| F11 | 2026-12-06 | plan | `ai.clip_model`: only `convnext_base_w` falls back to `xlm-roberta-base-ViT-B-32`; any other unknown name is a validation error (plan said all unknown names fall back) | `ClipModel._missing_` | replicate (plan fixed) | |
| F12 | 2026-12-06 | quirk | `OMOIDE_*` override values are persisted: the first start seeds config.yaml with them and `POST /api/config` saves the overridden values the UI got from `GET` | `config/__init__.py`, `api/config.py` | replicate | Keep env overrides out of the saved file |
| F13 | 2026-12-06 | quirk | On Windows `os.environ` uppercases names, so lowercase `omoide_*` variables count as overrides there (not on Linux) | `_apply_env_overrides` | replicate (`RuntimeEnv::from_process`) | |
| F14 | 2026-12-06 | bug | The first `load_settings()` takes `general.data_dir` from config.yaml when present (only `reload_settings` re-anchors it to the active profile), so a config copied from another profile opens that profile's DB until the next reload | `config/__init__.py` | **differs**: Rust always anchors `data_dir` to the active profile | |
| F15 | 2026-12-06 | quirk | `GeneralSettings.static_dir` defaults to the cwd-relative `dist/assets` and is **created** at import (a stray `dist/assets` dir appears in whatever cwd the app starts from) | `config/profiles.py::get_static_assets_dir` | **differs**: same value, no mkdir (Rust serves its own web bundle) | |
| F16 | 2026-12-06 | diff | Config parsing: PyYAML is YAML 1.1 (`yes/on` are bools, `1.0e3` is a string), `serde_norway` is YAML 1.2; Python's `int()` accepts non-ASCII digits in env values | config.yaml / env | **differs** for hand-edited oddities only; Rust is more lenient, never stricter | |
| F17 | 2026-12-06 | diff | The SQLAlchemy URL enables SQLite shared-cache mode (`cache=shared`, deprecated by SQLite, table-level `SQLITE_LOCKED`) | `GeneralSettings.database_url` | **differs**: private caches + WAL; `database_url` is still reported verbatim by `GET /api/config` | |
| F18 | 2026-12-06 | quirk | vec0 DDL text depends on origin: fresh Python DBs get `media/face/person_embeddings` from the initial migration `07e41014ba49` (dimension = CLIP setting at migration time), `ensure_vec_tables` is then a no-op | `alembic/versions/07e41014ba49`, `database.py` | Rust creates them with `ensure_vec_tables`' exact text; never compare DDL text | Check the CLIP-model-switch path (§6.2) |
| F19 | 2026-12-06 | quirk | `POST /api/config` validates the payload without resetting `is_binary`, `is_docker`, `data_dir`: the echoed response and the RAM++ preparation use the payload's values | `api/config.py::save_settings_endpoint` | **differs** (planned for P4): Rust's `finalize` always applies the runtime values | |
| F20 | 2026-12-06 | quirk | Legacy model migration uses `shutil.move`, which copies across drives (profile on another drive than `%APPDATA%`) | `GeneralSettings.model_post_init` | replicate (rename, else copy + delete) | |
| F21 | 2026-12-06 | cleanup | Port scripts: fixed the RAM++ predict loop and the frame-save line in `dump_parity_fixtures.py`; made its cluster capture tolerate the missing pandas (F6); `record_api.py` traversal check now sends `..%2F` because httpx normalizes `..` | `scripts/rust_port/` | n/a | |
| F22 | 2026-12-06 | cleanup | Replaced a real media path in a Rust unit test with a generic one (the repo is public) | `omoide-config/src/pypath.rs` | n/a | |
| F23 | 2026-12-06 | diff | Alembic on SQLite runs with "non-transactional DDL": a revision failing halfway leaves a partially applied schema (and the version unchanged). Rust runs each revision plus its version update in one transaction and rolls back on failure | `alembic/env.py`, `database.py::run_migrations` | **differs** (safer; success path identical) | |
| F24 | 2026-12-06 | quirk | Migration failures and unknown revisions don't stop Python: `run_migrations` logs a warning and the app starts on the old schema | `database.py::run_migrations` | replicate (`prepare_database` logs and continues) | Refuse to start on a failed migration |
| F25 | 2026-12-06 | bug | `f0a1b2c3d4e5_add_tagging_feedback` is the only recent revision without inspector checks: if `mediatagfeedback` or `mediataglink.auto_source` already exists the revision fails and the DB stays at `e8f9a0b1c2d3` forever (F24) | `alembic/versions/f0a1b2c3d4e5_*` | replicate | Make it conditional like the others |
| F26 | 2026-12-06 | quirk | `70b51c6758b2_remove_broken_status` uses double-quoted strings (`"failed"`), which SQLite only accepts as a legacy fallback (works while no such column exists and `SQLITE_DQS` is on, as in both builds) | `alembic/versions/70b51c6758b2_remove_broken_status.py` | replicate (verbatim) | |
| F27 | 2026-12-06 | quirk | Two migration files share the prefix `70b51c6758b2_` (`add_duplicateignore` = rev `70b51c6758b2`, `remove_broken_status` = rev `71b51c6758b2`), and the initial migration's file is named `07e41014ba49_*` but has revision `92f7ecebc445` | `alembic/versions/` | n/a (Rust keys by revision id) | Rename files after cutover |
| F28 | 2026-12-06 | quirk | The dev-profile DB has no videos, so `scene_embeddings` is empty and scene KNN has no read-compat check (see R14) | dev profile | n/a | Add a video to the dev profile or a synthetic DB |
| F29 | 2026-12-06 | plan | §6.3 planned a sqlx baseline migration + refusing old DBs; replaced by the full Alembic port (Q2) | PLAN.md §6.3 | n/a | |
| F30 | 2026-12-06 | diff | Python's file log only receives the `app` logger (uvicorn's logs go to the console only); Rust writes all enabled targets (Omoide DEBUG, `tower_http` INFO, others WARN) to both console and file | `app/logger.py`, `main.py` | **differs** (more complete file log) | |
| F31 | 2026-12-06 | diff | Python has no global exception/panic hook; Rust logs panics (ERROR) before the default hook. Rust also honors `RUST_LOG`, Python's levels are fixed | `app/logger.py` | **differs** (additive) | |
| F32 | 2026-12-06 | quirk | Python's `setup_logger()` runs at import and mutes `PIL.PngImagePlugin`/`PIL.TiffImagePlugin`; third-party loggers (onnxruntime, insightface, …) have no handler and are effectively silent | `app/logger.py` | Rust: non-Omoide crates at WARN | |
| F33 | 2026-12-06 | cleanup | `dump_migration_fixtures.py` snapshots with SQLite's backup API (folds the WAL into one file) instead of copying `-wal/-shm` side files | `scripts/rust_port/` | n/a | |
| F34 | 2026-12-06 | cleanup | `export_openapi.py` wrote openapi.json with `sort_keys=True`, which lost the property order (= FastAPI's JSON key order) that type generation needs; now exported unsorted (same content, verified) | `scripts/rust_port/export_openapi.py` | n/a | |
| F35 | 2026-12-06 | quirk | SQLModel **table** rows returned through a `response_model` (`Media`, `Face`, `Person`, `Tag`, `ProcessingTask`, `TimelineEvent`) serialize in `__dict__` order (whatever order SQLAlchemy loaded/refreshed the attributes, e.g. `status, processed, task_type, …`), and `ProcessingTaskRead(**base)` in kwargs order (`failure_count` before `current_item`); pydantic-only models keep declaration order | `models.py`, `api/tasks.py`, `api/tags.py`, `api/person/*` | **differs**: Rust always emits declaration order (JSON key order is not semantic) | |
| F36 | 2026-12-06 | quirk | 422 error items are `{type, loc, msg, input[, ctx]}` (pydantic-core order, `ctx` only for some error types), while openapi.json documents `loc, msg, type` | FastAPI `RequestValidationError` | replicate (actual order, `ctx` omitted when absent) | |
| F37 | 2026-12-06 | diff | Datetime input: pydantic keeps a tz-aware value (`…Z`/`+02:00`) and would echo it with its offset; `PyDateTime` drops the offset and keeps the wall-clock time, which is what SQLAlchemy stores in SQLite anyway. Output: naive `isoformat()` (`.ffffff` only when microseconds ≠ 0), sub-microsecond input truncated | `omoide-types/src/datetime.rs` | **differs** (input only) | |
| F38 | 2026-12-06 | quirk | Hand-built dict responses have branch-dependent key order (`ram_model_status`: the downloading state ends with `mode`, the others start with it) and ORM rows returned without a response model (`processors/exif`, `person/merge`) have `__dict__` order | `ram_models.py`, `api/processors.py`, `api/person/merging.py` | **differs**: fixed field order | |
| F39 | 2026-12-06 | bug | `POST /api/tasks/{id}/cancel` returns `{}`: it returns the ORM row after `safe_commit` expired it (the frontend ignores the body) | `api/tasks.py::cancel_task` | replicate (`EmptyObject`) | Return the cancelled task |
| F40 | 2026-12-06 | bug | `GET /api/media/{id}/processors/{name}` is polymorphic and partly wrong: `embedding_extractor` returns the media's first **Tag** (copy-paste from the tagger), `faces` returns raw `Face` rows, `auto_tagger` the tag list, `blur` `{laplacian_score}` or `{}`, processors without `get_results` `{}`. Only `exif` is used by the frontend | `processors/*.py::get_results` | replicate (types in `extra.rs`, `Option<Tag>` for the embedding extractor) | Drop the endpoint except `exif`, or fix the embedding output |
| F41 | 2026-12-06 | bug | Task timestamps mix time zones: `created_at` and the startup cleanup use local `datetime.now()`, while task runners and `cancel_task` use `datetime.now(UTC)`; SQLite stores both naive, so `started_at`/`finished_at` are UTC wall-clock next to a local `created_at` | `models.py`, `tasks/*.py`, `api/tasks.py`, `main.py` | replicate (P3 task code must use the same clock per field) | Use one clock (UTC) everywhere |
| F42 | 2026-12-06 | diff | Request bodies deserialize with strict serde; pydantic's lax coercions (`"5"` → 5, `"true"`/`1` → `True`, `5.0` → 5) are rejected. No recorded request relies on them (41/41 bodies are well-typed JSON from the frontend) | `omoide-types` request DTOs | **differs** | Apply `omoide_config::lax` deserializers if a client needs them |
| F43 | 2026-12-06 | diff | `GET /api/config` adds five computed `general` paths (`database_dir`, `omoide_dir`, `thumb_dir`, `models_dir`, `database_url`). The web side's `AppSettings` doesn't carry them (the server emits them via `to_api_json`); the React frontend declares but never reads them | `api/config.py`, `frontend/src/types.ts` | **differs** (web DTO only) | |
| F44 | 2026-12-06 | quirk | Number spelling differs, values don't: Python's `json` writes `1e-05`/`1e+16`, serde_json `1e-5`/`1e16` | JSON encoders | **differs** (bytes only) | |
| F45 | 2026-12-06 | quirk | `CombinedMediaSearchResult.persons`/`.media` are untyped `list`s (comments say `PersonRead`/`MediaPreview`), so openapi.json has no item schema | `schemas/search.py` | replicate (`Vec<serde_json::Value>`) | Type them when the server is ported (P4) |
| F46 | 2026-12-06 | quirk | `ProcessingTaskRead(ProcessingTask, table=False)` inherits the SQLAlchemy column attributes as field defaults (PydanticJsonSchemaWarning "Default value ProcessingTask.id is not JSON serializable"), so every field is optional in its schema | `models.py` | Rust: the inherited fields are required (they are always sent) | |
| F47 | 2026-12-06 | hazard | ort rc.15's Windows prebuilts (static ONNX Runtime 1.31) need MSVC ≥ 14.40: with the dev box's 14.35 (VS 17.5) linking fails with unresolved `__std_remove_1`, `__std_find_end_1`, `__std_max_8u`, … (the STL's vectorized algorithms). Every crate that links `omoide-ml` (server, desktop, tests) is affected | dev box toolchain | Workaround: `omoide-ml/load-dynamic` + `ORT_DYLIB_PATH`; §4.0 states the requirement | Update VS Build Tools on the dev box; CI runners have a current MSVC |
| F48 | 2026-12-06 | quirk | `gpu_priority` lists `DirectMLExecutionProvider` next to `DmlExecutionProvider`; ONNX Runtime only knows the latter, so the alias is dead | `app/accelerators.py` | n/a (Rust lists the real name only) | |
| F49 | 2026-12-06 | diff | Python leaves EP fallback to ONNX Runtime's Python wrapper (retries without the failing provider) and logs `session.get_providers()`; Rust registers each provider itself, skips failures with a warning, and logs the registered list | `app/accelerators.py::create_onnx_session` | **differs** (same outcome, different log lines) | |
| F50 | 2026-12-06 | quirk | `pad_token` in `tokenizer_config.json` may be an AddedToken dict; Python then uses pad id 0 but passes the dict as `pad_token` to `enable_padding` (would raise). None of the four models has a dict, and Rust treats a non-string as absent (pad id 0, pad token `""`) | `app/clip_onnx.py::ClipEncoder.__init__` | **differs** (only for a dict pad token) | |
| F51 | 2026-12-06 | diff | Python's `urlopen` has no timeout at all, so a dead connection hangs the CLIP download forever; Rust sets a 30 s connect timeout (no overall timeout, multi-GB files) | `app/clip_onnx.py::_download_file`, `_list_model_files` | **differs** | Read timeout / retries once optimizing |
| F52 | 2026-12-06 | quirk | `.complete` is never re-validated: a model dir with the marker but a deleted file fails to load and is never re-downloaded; a failed download leaves `*.part` files that the next attempt overwrites | `app/clip_onnx.py::ensure_model_files` | replicate | Verify required files before trusting the marker |
| F53 | 2026-12-06 | diff | Rust's Pillow NEAREST resize samples pixel centers in floating point; Pillow's fixed-point affine path can pick a neighboring source pixel at exact boundaries. No Omoide model's `preprocess_cfg.json` uses `nearest` | `omoide_ml::pillow::resize_nearest` | **differs** (unused path) | Port Pillow's affine nearest if a caller needs it |
| F54 | 2026-12-06 | cleanup | §5.2 named `fast_image_resize` and `html-escape`; both would have produced different CLIP inputs. Replaced by exact ports (decisions 2026-12-06, P2-1) | PLAN.md §5.2 | done | |
| F55 | 2026-12-06 | plan | The venv runs **insightface 2.1**, not 0.7: `FaceAnalysis` gained model-package manifests, add-ons (liveness), multi-size detection and stable argsorts. With Omoide's arguments (legacy pack dirs, `det_size=(640, 640)`, no add-ons) the computation is the 0.7 one; §5.3 now cites 2.1 | `insightface/app/face_analysis.py`, `model_zoo/scrfd.py` | n/a | Pin insightface in requirements before upgrading again |
| F56 | 2026-12-06 | quirk | `cv2.resize(..., INTER_LINEAR)` silently runs INTER_AREA (rounded 2×2 mean) when both scale factors are exactly 2: every 1280×960 / 960×1280 frame's detector input. Also, the u8 linear kernel rounds as `((S0>>4)*b0>>16 + (S1>>4)*b1>>16 + 2) >> 2`, not `(S0*b0 + S1*b1 + 2^21) >> 22` | OpenCV `imgproc/src/resize.cpp` | replicate (`cv::resize_linear`) | |
| F57 | 2026-12-06 | cleanup | `FaceAnalysis("buffalo_l", allowed_modules=[detection, recognition])` creates ONNX sessions for all five pack files (1k3d68, 2d106det, genderage too) and then drops three; with buffalo_s it also loads det_10g before swapping it out. `_analyze` computes `norm_crop` twice per face (once in `ArcFaceONNX.get`, again for the mirror). Rust loads two models and aligns once | `app/processors/faces.py::_build_face_analysis`, `_analyze` | **differs** (startup time/memory only) | |
| F58 | 2026-12-06 | quirk | `os.environ.setdefault("ORT_DISABLE_MEMORY_ARENA", "1")` in `FaceProcessor.load_model` is dead: no ONNX Runtime binary reads that variable (the string isn't in `onnxruntime.dll`) | `app/processors/faces.py::load_model` | not replicated | Use `SessionOptions.enable_cpu_mem_arena = False` if arena memory matters |
| F59 | 2026-12-06 | bug | InsightFace's pack install counts an existing `<root>/models/<pack>` directory as installed and extracts the zip in place, so an interrupted extraction leaves a broken pack that is never repaired; the zip download has no temp file or hash check. Rust downloads to `.part`, extracts into `<pack>.part` and renames | `insightface/utils/storage.py::download` | **differs** (failure handling only; the zip is kept like Python) | Verify the expected files of a pack |
| F60 | 2026-12-06 | diff | skimage's `_umeyama` runs in float32 for float32 keypoints (means, `A`, LAPACK `sgesdd`); Rust computes the SVD in float64, so the 2×3 matrix differs in the last bits and 394 of 8.87M aligned-crop pixels differ by ≤ 4 (feature cosine ≥ 0.99999) | `insightface/utils/face_align.py::estimate_norm` | **differs** (within §10.2) | |
| F61 | 2026-12-06 | quirk | Pillow (≥ 10.x, incl. 13.0) runs the **vertical pass first** when the height shrinks by more than twice the width's reduction (`ImagingResampleInner`: `!((in_h - h) > 0 && (in_h - h) > (in_w - w) * 2)`); the intermediate rounding differs, so a port that always goes horizontal-first is off by ±1 on such resizes (e.g. portrait frames → RAM's 384×384) | Pillow `libImaging/Resample.c` | replicate (`pillow::resize_u8`) | |
| F62 | 2026-12-06 | diff | RAM++ status `error` texts: Rust reports its own messages for network/IO failures (`download of <url> failed: …`) where Python shows `str(exception)` from urllib; the verification texts (`RAM++ download size mismatch: …`, `… verification failed: …`) are identical | `app/ram_models.py::ensure_ram_model_files` | **differs** (error text only) | |
| F63 | 2026-12-06 | quirk | With `photo_views: center`, tagging reuses the media's stored **search** embedding (`stored_vectors`) instead of encoding a tag view; that embedding was produced by whatever pipeline version imported the media, so in the dev DB it differs from a fresh encoding of the current pipeline by up to 0.06 in tag score (29 of 116 media would get a different tag set). The Rust port must read the stored vector too, not re-encode | `app/tagging_features.py::stored_vectors`, `tagging_service.py` | replicate (P3) | |
| F64 | 2026-12-06 | quirk | `scipy.fftpack.dct` returns exactly 0 for the AC terms of a flat 32×32 image, so `imagehash.phash` of any flat image is `8000000000000000`; a direct-sum DCT leaves ~1e-13 noise and random bits there | `imagehash.phash` | replicate (even/odd DCT) | |
| F65 | 2026-12-06 | diff | JPEG decoding decides phash bits: the `image` crate (zune-jpeg) differs from Pillow's libjpeg-turbo by ±1–2 on most pixels (4 of 138 fixture hashes off by 2 bits); libjpeg-turbo via `turbojpeg` is identical. `turbojpeg`'s default `require-simd` needs `nasm` | `app/raw.py::open_image` | replicate (turbojpeg) | |
| F66 | 2026-12-06 | bug | Pillow converts 16-bit grayscale (`I;16`) to `L` by **clipping at 255**, so nearly every 16-bit grayscale image becomes flat white and gets the phash `8000000000000000`; all such images count as duplicates of each other | `imagehash.phash` via `Image.convert("L")` | replicate (C5); fix later by scaling `>> 8` | |
| F67 | 2026-12-06 | bug | The `compute_blur_scores` task scores media with a different metric than `BlurProcessor`: thumbnail first, JPEG `draft("L")`, Pillow BILINEAR resize and **no CLAHE**, so task-scored and processor-scored media sit on different scales under the same Blurry threshold | `app/tasks/blur.py::_score_from_path` vs `app/processors/blur.py::_laplacian_score` | replicate (P3-9); fix later by sharing `_laplacian_score` | |
| F68 | 2026-12-06 | quirk | OpenCV's 8-bit `COLOR_RGB2GRAY` uses `gray_shift = 15` coefficients (`R*9798 + G*19235 + B*3735 + 2^14 >> 15`), not the 14-bit `R2Y/G2Y/B2Y` YUV constants; the 14-bit formula is off by 1 on ~0.1 % of pixels and shifts blur scores by up to 0.13 % | OpenCV `color_rgb.simd.hpp` `RGB2Gray<uchar>` | replicate | |
| F69 | 2026-12-06 | quirk | `PCA(64, random_state=42)` switches solver with the batch size (sklearn `"auto"`: exact `covariance_eigh` from 5120 faces, `randomized` from 81 to 5119, exact `full` below), and the randomized result decides real clusters: exact PCA changes the real-face labels to ARI 0.950, other seeds to 0.93–0.94. Person clusters of mid-size libraries hinge on one random draw | `tasks/clustering_algorithms.py::_cluster_embeddings_hdbscan` | replicate (`pca::sklearn_pca`); revisit later (exact PCA everywhere) | |
| F70 | 2026-12-06 | quirk | hdbscan sorts MST edges with numpy's default (unstable) `argsort`; mutual-reachability weights tie often (67 ties on `real_faces`), and the tie order changes the dendrogram: a stable sort gives ARI 0.989 / noise +0.4 pt on the same data. numpy's SIMD sort kernels differ per CPU, so Python's clusters are not reproducible across machines | hdbscan `_hdbscan_prims_kdtree` (`np.argsort(min_spanning_tree.T[2])`) | **differs** (stable order; within the ARI gate) | |
| F71 | 2026-12-06 | quirk | Chinese Whispers drops `indices[i][0]` as "self". With duplicate embeddings, self and its duplicates all sit at distance 0 and their order is arbitrary, so a real duplicate neighbour can be dropped instead of self. sklearn also zeroes the self-distance only when the k-NN query runs as a single chunk (`X is Y`, up to ~8900 faces at the default working memory); larger batches keep float32 noise there | `tasks/clustering_algorithms.py::_cluster_embeddings_chinese_whispers` | **differs** slightly (Rust always zeroes the diagonal; ties by index) | |
| F72 | 2026-12-06 | quirk | `reverse_geocoder` finds the "nearest" city by euclidean distance in raw lat/lon degrees: no `cos(lat)` scaling and no wrap-around at ±180°. At 35°N a city 10 km east beats one 9 km north-east, and near the antimeridian the other side of the world wins. Its `geodetic_in_ecef` (which would fix this, but uses `sin(lat)` in degrees and the removed `np.float`) is never called | `reverse_geocoder/__init__.py` (`RGeocoder.__init__`, `query`) | replicate (`geocode::Geocoder`); fix later with the unit-sphere search | |
| F73 | 2026-12-06 | quirk | The tagging lab's pilot report (`.data/tagging-lab/evaluation.json`) is stale: its `descriptions-*` rows were computed with the old 0.25 description cutoff (fixed cutoff and calibration default), while `coco-predictions.json` and the validation report match the current script (0.20). Re-evaluating the pilot's stored scores with the current script gives e.g. descriptions-center-calibrated F1 0.5051 instead of the reported 0.3488 | `scripts/evaluate_tagging.py`, lab artifacts of 2026-12-01 | n/a (the gate re-evaluates the stored scores) | Re-run `evaluate_tagging.py` to refresh the report |
| F74 | 2026-12-06 | difference | RAM++ fp16 scores on DirectML differ from CPU by up to 4.9e-3, enough to move 1–2 labels in the calibrated holdout (pilot ram-hybrid-calibrated F1 0.7788 on DirectML vs 0.7679 on CPU; validation 0.7702 vs 0.7666). CLIP shows no such effect (≤ 8e-7) | `app/ram_onnx.py` with `DmlExecutionProvider` | n/a (Rust matches Python CPU exactly; GPU providers are P2-0) | Compare GPU providers when P2-0 runs |
| F75 | 2026-12-07 | quirk | The GPU flavor lists TensorRT but can't load it: the CUDA cuDNN runtime image has no TensorRT (`libnvinfer.so.10` missing), so registering `TensorrtExecutionProvider` fails and only CUDA + CPU remain. Python's GPU image (`onnxruntime-gpu[cuda,cudnn]==1.27.0`, no TensorRT) does the same: TensorRT is in `get_available_providers()`, session creation drops it with an error log. CUDA comes first in the priority list, so TensorRT would get no nodes anyway | `app/accelerators.py` `resolve_onnx_providers`; `Dockerfile` GPU stage | replicate (Rust warns `TensorrtExecutionProvider unavailable: … libnvinfer.so.10 …` and keeps CUDA) | Resolved 2026-12-07: TensorRT installed and used (F76) |
| F76 | 2026-12-07 | diff | The Rust GPU flavor uses TensorRT, Python's never did (F75): TensorRT 10 is installed and `TensorrtExecutionProvider` comes before CUDA (ONNX Runtime assigns each node to the first provider that takes it). fp32 with engine cache and explicit profiles. Probe, batch 1, warm cache (CUDA → TensorRT fp32 → TensorRT fp16): CLIP B-32 3.7/~4/1.7 ms, 643/380/208 MiB; ViT-L-14 30/24/9.6 ms, 2070/1224/635 MiB; ArcFace 4.7/3.3/1.4 ms (fp16 cosine 0.999939); SCRFD 10/5.2/2.9 ms. Without profiles every new input shape would build a new engine (~20 s) | `app/accelerators.py` `resolve_onnx_providers` | differs (user decision, §14) | fp16 as an opt-in setting (2–3× faster, cosine ≥ 0.99994; check against C3/C4 and the tagging gate) |
| F77 | 2026-12-07 | hazard | ort's `copy-dylibs` places **symlinks** to `~/.cache/ort.pyke.io/dfbin/<target>/<hash>/libonnxruntime_providers_*.so` next to the binary, not copies. In a container whose cache isn't persisted (or a multi-stage build that copies the links), the providers fail to load | ort-sys rc.15 build script | n/a (smoke test persists the cache in a volume; §11.2 says `cp -L`) | P6-2 |
| F78 | 2026-12-07 | diff | ffmpeg discovery without environment changes: Python prepends the ffmpeg dir to `PATH` and `setdefault`s `FFMPEG_PATH`, so child processes inherit them and the bare `ffprobe` resolves there. Rust keeps the dirs in process state, searches them first in `which`/`ffprobe_binary` and spawns by full path; children don't inherit a changed `PATH`. Also: `_locate_binary`'s `rglob` matches directories too (a `share/doc/ffmpeg` folder could be returned as the binary); Rust only takes files. `which` copies CPython's Windows rules (current dir first unless `NoDefaultCurrentDirectoryInExePath`, `PATHEXT` spelling → `ffmpeg.EXE`) | `app/ffmpeg.py`, `shutil.which` | differs (env, rglob dirs), replicate (which) | Drop the cwd-first lookup after cutover |
| F79 | 2026-12-07 | bug | `subprocess_helpers._patch_ffmpeg_windows_popens` sets `ffmpeg._run.subprocess.Popen = _wrapped_popen`, but `ffmpeg._run.subprocess` is the global `subprocess` module: on Windows every later `subprocess.Popen` in the process is a plain function. Importing `asyncio` afterwards fails (`class Popen(subprocess.Popen)`: `TypeError: function() argument 'code' must be code, not str`); the app only works because asyncio is imported earlier. Side effect: every Popen in the app gets the no-window flags | `app/subprocess_helpers.py` | n/a (Rust sets `CREATE_NO_WINDOW` per command; the generator imports asyncio first) | Fix in Python if it stays in use |
| F80 | 2026-12-07 | bug | The hardware encoder probe encodes a 16×16 frame, below NVENC's minimum size (`InitializeEncoder failed: invalid param (8): Frame Dimension less than the minimum supported value`); at 256×256 `h264_nvenc` works on the dev box (RTX 3060). So NVIDIA GPUs never get NVENC and conversion stays on libx264. QSV fails for real (no Intel GPU), AMF has no driver; result: no hardware encoder on the dev box | `app/accelerators.py` `_probe_ffmpeg_encoder` | replicate (same probe, same choice) | §13.1 L2 |
| F81 | 2026-12-07 | diff | RAW and EXIF reading. (1) RAW: rawpy's `extract_thumb()` returns the embedded JPEG bytes, which Pillow opens as a JPEG (its own EXIF orientation, `draft` half-scale decode in `load_photo_scene`); rawler's `preview_image` returns decoded pixels (its JPEG decoder, full size, orientation 1), and its choice of preview may differ from LibRaw's. No RAW fixtures exist (R14), so this is unverified. (2) kamadak-exif rejects EXIF blocks Pillow reads (the synthetic orientation fixtures: a sub-IFD with a non-zero next-IFD pointer → `Unexpected next IFD`); Rust uses `continue_on_error` and keeps the partial result, like Pillow | `app/raw.py`, `PIL.Image.getexif` | (1) **resolved 2026-12-07** for TIFF-based RAW: `decode::embedded_jpeg` picks LibRaw's embedded JPEG (byte-identical on the ARW/CR2/DNG samples) and opens it as a JPEG with LibRaw's orientation; other RAW keeps rawler's preview. (2) replicate | |
| F82 | 2026-12-07 | hazard | HEIF pixels depend on the libheif build: the dev box uses pillow-heif's bundled libheif 1.23.6 (bit-identical); Docker's `libheif1` on Ubuntu 24.04 / Debian is older (1.17.x), and its YCbCr→RGB conversion may differ by ±1 from what the Python image (pillow-heif wheel, libheif 1.2x) produces | `omoide-media::heif` | n/a | P6-1/P6-2: check `photo.heic` in the container, or ship a newer libheif |
| F83 | 2026-12-07 | hazard | `turbojpeg`'s bundled libjpeg-turbo builds with the static CRT on MSVC (`WITH_CRT_DLL=OFF`): linking prints `LNK4098: LIBCMT conflicts with other libraries`. Harmless while turbojpeg frees its own buffers, but two CRTs in one process | `turbojpeg-sys` cmake build | n/a | P6-3: build libjpeg-turbo with `WITH_CRT_DLL=ON` (or a system lib) for the desktop binary |
| F84 | 2026-12-07 | bug | `_split_by_frames` appends the duration itself as the last sample (`if ts[-1] + 1 < duration`), but a seek to the exact end never returns a frame: on every fixture video (e.g. 80.0 of 80.0 s) the batch misses it, a second ffmpeg process retries it alone and it is dropped. The last kept scene already ends at the duration | `app/frames.py::_split_by_frames` | **fixed** (§16.1) | |
| F85 | 2026-12-07 | quirk | PySceneDetect's `HistogramDetector` tests `if not self._last_scene_cut`, so frame 0 counts as "unset": the reference becomes the first *non-zero* processed frame (frame 3 with `frame_skip=2`), and the first cut must be ≥ 503, not 500 | `scenedetect/detectors/histogram_detector.py` 0.6.6 | **fixed** (§16.1) | |
| F86 | 2026-12-07 | diff | Video decoding by the ffmpeg CLI instead of OpenCV: frames are converted to RGB by ffmpeg's swscale (OpenCV: its bundled FFmpeg, own `SWS_BICUBIC` BGR context); the full-decode end frame comes from ffmpeg's `frames decoded` summary; header values from ffprobe (first non-cover-art video stream; `av_guess_frame_rate`'s `ticks_per_frame` codec branch is not replicated); phash seeks to `(k - 0.5)/fps`. Identical on the fixtures, but VFR video, a non-zero `start_time` or odd codecs may shift a sample by a frame. Without ffmpeg, Rust can't do the full-decode fallback (Python's OpenCV path needed none) | `app/frames.py`, `app/phash.py` | differs (method) | Add a real phone video (VFR, rotation) to the fixtures (R14) |
| F87 | 2026-12-07 | quirk | Smaller extraction details: (1) `_extract_frame_worker` calls ffmpeg with **no timeout** (a hung decode blocks the worker forever); Rust uses 70 s like a 1-input batch. (2) Retried frames write their thumbnails from worker threads in completion order; Rust saves all thumbnails in timestamp order, which only changes which rotated folder a thumbnail lands in. (3) `_limit_scene_results` thins the scene list, then `_split_by_scenes` rebuilds contiguous ranges from the kept starts, so a kept scene absorbs the dropped ones after it | `app/frames.py` | (1)(2) differ, (3) replicate | |
| F88 | 2026-12-07 | hazard | `serde_json` without the `float_roundtrip` feature parses some decimals 1 ULP off (`1.2458333333333333` → `…331`), found when a fixture timestamp compared unequal; Python's `json` is exact | serde_json 1.x number parser | n/a (feature enabled workspace-wide, §14) | |
| F89 | 2026-12-07 | bug | `_load_thumb_folder_state` sorts the subfolders with `int(folder.name)`: any non-numeric folder in `thumbnails/media`, `faces` or `scenes` (e.g. a stray `tmp`) raises `ValueError`, and from then on every thumbnail of that kind fails | `app/thumbnails.py` | **fixed** (§16.1) | |
| F90 | 2026-12-07 | bug | `thumbnail((360, -1))`: with height `-1` Pillow's "already small enough" test (`x >= width and y >= height`) can never pass, so images narrower than 360 px are scaled **up** to 360 (12 fixture face crops and `syn_tiny`); a 3×1000 strip becomes 360×120000 and `save` fails ("broken data stream"), leaving it without a thumbnail. The video path's `scale=360:-1` upscales the same way. Side effect: JPEG `draft` never scales either (`h // -2` is negative), so thumbnails always decode at full size | `app/thumbnails.py`, `app/media_files.py::process_file` | **fixed** (§16.1) | Draft decoding for speed (§13.1) |
| F91 | 2026-12-07 | bug | Pillow's `reduce()` rejects `I;16` ("image has wrong mode"), so 16-bit grayscale images large enough for `reducing_gap` (source ≥ 4× the thumbnail on an axis) get **no thumbnail**: `process_file` drops it and `generate_thumbnail` returns "Unexpected error generating thumbnail" | Pillow 13 `Image.resize`/`Reduce.c` via `thumbnail()` | **fixed** (§16.1) | |
| F92 | 2026-12-07 | quirk | `generate_thumbnail` for videos accepts any existing file at the target path after ffmpeg exits 0: when `-ss 1` writes nothing (clip under 1 s) and an older thumbnail of the same media sits at the same path (regeneration in the same folder), that stale file is returned and `-ss 0` is never tried. Found because the generator's second pass hit it | `app/thumbnails.py::generate_thumbnail` | replicate | Remove the target before regenerating (needs care: on failure the old thumbnail is still referenced) |
| F93 | 2026-12-07 | diff | Thumbnail details: (1) Pillow's mode is rebuilt from the decode: `P` (NEAREST) is recognised for PNG palettes only, so BMP/TIFF palette images resize BICUBIC in Rust; (2) only a JPEG `COM` is carried into the thumbnail (Pillow would also copy a `comment` from other formats' info); (3) decode failures carry Rust's error text in `processing_error`, not Pillow's; (4) cleanup: `pillow_convert_rgb` clipped 16-bit gray+alpha at 255 instead of taking the high byte like Pillow's `LA;16B` (Rust bug from P3-2, fixed) | `omoide-media::thumbnails`, `decode.rs` | differs (1–3), fixed (4) | |
| F94 | 2026-12-07 | bug | EXIF text keeps NUL padding: Pillow strips one trailing NUL, so a `Make` written as `Canon\x00\x00` (fixed-size fields, common in camera firmware) is stored as `Canon\x00` and never equals `Canon` in filters. Same for space padding (the Ricoh GR IIIx writes `RICOH GR IIIx      `) | `processors/exif.py` via Pillow `getexif()` | **fixed** (§16.1) | |
| F95 | 2026-12-07 | bug | EXIF ASCII is decoded as Latin-1, so UTF-8 make/model text (phones write it) is stored as mojibake (`SÃ¶ny`) | Pillow `TiffImagePlugin` ASCII decoding | **fixed** (§16.1) | |
| F96 | 2026-12-07 | bug | A multi-value `ISOSpeedRatings` (a tuple, e.g. `(100, 200)`) makes `int(...)` raise, and the whole EXIF record is lost (marker row only: no date, camera, GPS) | `processors/exif.py::_process_image` | **fixed** (§16.1) | |
| F97 | 2026-12-07 | quirk | Videos without a model tag get `model = ""` instead of `None`, so "unknown camera" groups split between `""` and `NULL` | `processors/exif.py::_process_video` | **fixed** (§16.1) | |
| F98 | 2026-12-07 | quirk | EXIF records keep Python's odd values: a `0/0` rational gives NaN, so `exposure_time` becomes `"nan"`, `aperture` `"Fnan"`, and NaN floats are stored as NULL by SQLite; a GPS coordinate without exactly three parts raises in `_to_decimal` and loses the whole record; an unparsable video `creation_time` loses the video record | `processors/exif.py` | **fixed** (§16.1) | |
| F99 | 2026-12-07 | diff | EXIF reading differences: (1) RAW EXIF: Python reads the EXIF of rawpy's preview, which is LibRaw's synthetic `dcraw v9.26` header (LibRaw's normalized names `Sony`/`Canon EOS 200D` → `EOS 200D`/`Ricoh` instead of the camera's `SONY`/`Canon EOS 200D`/`RICOH IMAGING COMPANY, LTD.`, `DateTime` only, no `FocalLengthIn35mmFilm`; GPS untested, the samples have none); Rust reads the RAW container (verified on the samples, 2026-12-07); (2) only ASCII, SHORT/LONG and RATIONAL tags are mapped like Pillow; `UNDEFINED`/`BYTE` make/model values (rare) are not decoded the same way | `omoide-media::exif` | (1) **fixed** (§16.1), (2) differs | |
| F100 | 2026-12-07 | quirk | XMP export/import behaviour kept as is: (1) rewriting an existing sidecar drops its comments and `<?xpacket?>` wrapper (ElementTree loses them); (2) export writes `xmp:Rating` as `max(1, rating)` for favorites and `min(0, rating)` otherwise, so a 4-star non-favorite exports 0 and its stars are lost on re-import (**fixed**, §16.1); (3) `Iptc4xmpCore:Location` is set to the city (it is a sublocation field); (4) deleting a sidecar keeps everything it imported (owned tags, GPS) | `app/xmp.py` | (2) **fixed** (§16.1), rest replicate | Review (1), (3), (4) with the geotag/XMP UI work |
| F101 | 2026-12-07 | diff | XMP edge differences: Python's `float()`/`int()` accept non-ASCII Unicode digits in ratings and coordinates, Rust doesn't (the import fails as invalid); RAW stem matching uses Unicode lowercase instead of `str.casefold()` (differs for `ß` and a few others); `os.path.normcase` is approximated by lowercasing | `omoide-media::xmp` | differs | |
| F102 | 2026-12-07 | quirk | `app/raw.py::open_image` calls `image.load()` on the RAW preview, so `load_photo_scene`'s `draft()` has no effect: RAW previews (6000×4000 on the CR2/DNG samples) always decode at full size, ~4× the work of the half-scale decode other large JPEGs get | `app/raw.py`, `app/frames.py` | replicate (`OpenedImage::loaded`) | §13.1 L4 |
| F103 | 2026-12-07 | bug | `update_exif_gps` damages originals: for anything piexif can't insert into (not JPEG/WebP) it re-saves the image with Pillow: an animated GIF keeps 1 of its frames (and gets no GPS, GIF has no EXIF), a multi-page TIFF is truncated (116 bytes on the test file) and then raises, HEIC is re-encoded lossily, PNG loses its text chunks and its existing EXIF (piexif can't load PNG, so the EXIF is rebuilt from nothing), BMP is rewritten without GPS, videos raise. On JPEG, piexif rebuilds the EXIF block: tags missing from its tables are dropped, the maker note moves (its internal offsets break for most makers), a JFIF `APP0` before a missing EXIF segment is replaced, and a parse error wipes the whole EXIF block down to GPS only. Shown on temp copies in `dump_geotag_fixtures.py` | `app/media_files.py::update_exif_gps`, piexif 1.1.3 | **fixed** (§16.1) | |
| F104 | 2026-12-07 | quirk | GPS write details kept: `_decimal_to_dms` rounds the seconds after splitting, so 10.999999999° becomes 10° 59′ 60.00″ (valid value, odd notation); the file is rewritten in place, not atomically (a crash mid-write corrupts it; kept to preserve file identity, ACLs and creation time); `_write_block_reason`'s sidecar probe for a missing sidecar names a random temp file in Python, the folder in Rust | `app/media_files.py`, `app/api/media/geotagging.py` | replicate, (3) differs | |
| F105 | 2026-12-07 | bug | `auto_select_profile_face`'s fallback (persons without usable embeddings) reads the stored `[x, y, w, h]` box as `[x1, y1, x2, y2]`, so its "largest face" is `(w − x)·(h − y)` and favors faces near the top left | `app/persons.py` | **fixed** (§16.1) | |
| F106 | 2026-12-07 | bug | `FaceProcessor.reset_for_media` deletes the media's unassigned faces without clearing a person's `profile_face_id` that points at one of them; with foreign keys on, the flush fails and the reset (a forced faces run of that media) raises | `processors/faces.py` | **fixed** (§16.1) | |
| F107 | 2026-12-07 | bug | `run_processor/embedding_extractor` with `image_embedding_processor_active` off: `load_model` never loads CLIP, so `process` raises `AttributeError` on the first photo and the task fails | `processors/embedding_extractor.py` | **fixed** (§16.1) | |
| F108 | 2026-12-07 | bug | Task loop accounting: (1) forced and offset-paged `run_single_processor` runs end with `total = processed + every processable media` (a forced EXIF run of 158 media finishes at 158/316); (2) a processor exception in `run_single_processor`/`run_processors_for_media` escapes and fails the whole task; (3) a processor that returns success without clearing its pending flag (the embedding extractor on stored scenes without embeddings) is fetched again in every batch: `run_media_processing` and the non-paged `run_single_processor` loop forever | `tasks/media_processing.py` | **fixed** (§16.1) | |
| F109 | 2026-12-07 | diff | Session model: Python's long-lived SQLAlchemy session holds its write transaction from the first flush until the next commit, across inference; Rust writes in autocommit or short `BEGIN IMMEDIATE` units (scenes + `extracted_scenes` together, a processor's rows + flags together) and the task's `processed` per item (Python: per batch and at processor commits). `run_single_processor` loads its model after the heavy-write lock (Python before it, racing a running task). Error texts: `Failed to extract frames: …` uses Rust decoder messages and approximated exception names (`OSError`, `PermissionError`, `VideoOpenFailure`); without ffmpeg a video gets `RuntimeError` (Python: whatever the subprocess raised) | `omoide-tasks` | differs | |
| F110 | 2026-12-07 | quirk | A cancel committed before a task starts is overwritten when the task sets `status = running`, so the task runs anyway (kept: the API only cancels running tasks) | `tasks/media_processing.py` | replicate | |
| F111 | 2026-12-07 | bug | Face thumbnails: `Image.thumbnail((320, -1))` with a computed height scales crops narrower than 320 px up to 320 px (the F90 bug in `FaceProcessor._parse_faces`); every fixture face (1051, all narrower than 320 px) is stored upscaled | `processors/faces.py` | fix | |
| F112 | 2026-12-07 | diff | `FaceProcessor.load_model` builds the face models on every load, even with the processor disabled; the port builds them when the processor is active or first runs | `processors/faces.py` | diff (no output change) | |
| F113 | 2026-12-08 | bug | `run_scan` and `clean_missing_files` ignore `heavy_writer`'s result: cancelled while waiting for the lock, they run without it (the scan imports at least one batch before it sees the cancel; the cleanup does the whole run and overwrites `cancelled` with `completed`, as it never checks for a cancel) | `tasks/scan.py`, `tasks/maintenance.py` | **fixed** (§16.1) | |
| F114 | 2026-12-08 | bug | `clean_missing_files` with `auto_cleanup_without_review` and a grace period > 0 compares the stored `missing_since` (naive, from SQLite) with an aware cutoff: `TypeError: can't compare offset-naive and offset-aware datetimes` as soon as a media was flagged by an earlier run (verified by `dump_scan_fixtures.py`). The cleanup task crashes, and in the auto-scan chain the scan never runs; with the default 72 h nothing is ever deleted | `tasks/maintenance.py` | **fixed** (§16.1) | |
| F115 | 2026-12-08 | bug | With `auto_clean_on_scan` off (the default), `run_cleanup_and_chain` never finishes the `clean_missing_files` task the scheduler created: it stays `pending`. The scheduler skips its run while any task created in the last 6 h is pending or running, so auto-scan runs at most every 6 h whatever `scan_interval_minutes` says | `tasks/pipeline.py`, `main.py` | **fixed** (§16.1): the skipped step is completed (`total = 0`) | |
| F116 | 2026-12-08 | diff | Decoder error texts in `processing_error`/task failures: libjpeg-turbo's `Premature end of JPEG file` is reported as Pillow's `image file is truncated (0 bytes not processed)` (Pillow's count is its undecoded buffer rest, 0 for a JPEG cut short; another count would differ); other decode errors keep the Rust decoder's message. `Unable to read image: …` no longer names the path (Python's `str(exc)` doesn't) | `omoide-media::decode` | differs | |
| F117 | 2026-12-08 | quirk | SQLAlchemy's `JSON` type writes Python `None` as the JSON text `'null'`, so every scanned media has `xmp_state = 'null'`, not SQL NULL (an `IS NULL` test misses them); the cleanup resets `missing_confirmed` to false on every run for media still missing (harmless: confirming deletes the media) | `models.py`, `tasks/maintenance.py` | replicate | Store SQL NULL after cutover |
| F118 | 2026-12-08 | diff | Scan details: each insert and each XMP import commits on its own (Python: one transaction per batch, sidecar import in a savepoint; F109); Python's `try/except: pass` around a media dir's known-media pass hides database errors and skips that dir's remaining media, Rust returns the error (task failed); `str.isalpha` in the thumbnail-name check is `char::is_alphabetic` minus numeric characters; paths that aren't valid Unicode are stored lossily (Python: surrogate escapes); without ffmpeg, videos get no pHash and thumbnails fail (Python hashes with OpenCV) | `omoide-tasks::scan` | differs | |
| F119 | 2026-12-08 | quirk | With `write_xmp_sidecars` on, every scan imports and then exports the sidecar of every known media under the media dirs (the unchanged-sidecar shortcut only applies when writing is off), a full rewrite pass per scan | `tasks/scan.py` | replicate | Export only changed media |
| F120 | 2026-12-08 | quirk | `run_person_clustering`'s chunked path is dead: `cluster_chunk_size` is `cluster_batch_size` and a batch never exceeds it (had it run, `processed` would count each face twice). The batch loop stops at the first batch shorter than `cluster_batch_size` after unusable vectors are skipped, and `last_id` is the last *usable* face, so a zero or non-finite embedding in a full batch ends seeding early (the rest is only matched) | `tasks/person_clustering.py` | replicate (chunked path not ported) | Drop the dead path in Python |
| F121 | 2026-12-08 | bug | The leftover matching pass (`_bulk_assign_faces_to_persons`) assigns faces without updating the persons' `appearance_count` (only clustering and merges set it), so person lists show and sort by stale counts until an API edit recalculates them; merges keep the person with the stale higher count | `tasks/face_matching.py` | fixed (§16.1) | |
| F122 | 2026-12-08 | diff | Chinese Whispers k-NN ties: for exact duplicate embeddings (the same photo or video imported twice) sklearn orders equal distances by numpy's unstable (SIMD) `argpartition`/`argsort`, the port by index. Duplicate groups can then join different clusters: ARI 0.993 on the processing faces (205 of 1051 faces duplicate others), 1.0 without the duplicates | `clustering_algorithms.py` (`NearestNeighbors`) | differs | Deduplicate identical embeddings before clustering |
| F123 | 2026-12-08 | diff | The profile face of a new person is `argmax(embeddings @ centroid)`; on near-ties (any two-face cluster: both similarities are `(1 + cos)/2`) OpenBLAS `sgemv` rounding decides in Python, a float64 sum in the port (no float32 accumulation order reproduced numpy on more than 135 of 200 pairs). 6 of 71 persons get the other face of the pair (13 after the fixture's rerun) | `_assign_faces_to_clusters` | differs (cosmetic) | |
| F124 | 2026-12-08 | quirk | `merge_similar_persons` clears the task's whole progress entry in its `finally` (also with no candidates), so the UI shows no step between merging and the matching pass; the leftover pass doesn't rebuild the persons' centroids, so `person_embeddings` (merge search, similar-person suggestions) keeps the clustering centroid until a merge or edit | `tasks/person_merging.py`, `tasks/face_matching.py` | replicate | Rebuild centroids after matching |
| F125 | 2026-12-08 | bug | `run_duplicate_detection` ignores a cancel during hash generation: `generate_hashes` returns early, but the task goes on grouping and sets itself back to `running` (and later `completed`); it also ignores `heavy_writer`'s result (F113) | `tasks/duplicates.py::run_duplicate_detection` | fixed (§16.1) | |
| F126 | 2026-12-08 | bug | `compute_blur_scores` never sets `running`, `started_at` or `finished_at`: the task shows as pending until it completes, without times; a cancel while it waits for the lock is ignored | `tasks/blur.py` | fixed (§16.1) | |
| F127 | 2026-12-08 | bug | `run_build_events` and `run_geocode_places` ignore `heavy_writer`'s result like F113: cancelled while waiting, they run without the lock and `_start_task` overwrites the cancel with `running` | `tasks/organize.py` | fixed (§16.1) | |
| F128 | 2026-12-08 | diff | Geocoding ties: `rg_cities1000` has 233 groups of places at identical coordinates (469 places); cKDTree returns the one its leaf order meets first (the first CSV row in 136 groups, a later one in 97), Rust the lowest CSV row. A location nearest to such a spot gets the other name (e.g. Zeuthen vs Eichwalde, same coordinates) | `reverse_geocoder` / `omoide_ml::geocode` | accept | |
| F129 | 2026-12-08 | bug | `run_convert_media` sets `processed = 100` and calls `_finish`, which refreshes the task before saving: the 100 is dropped and a completed conversion stays at its last reported percentage (85 % on the fixture) | `tasks/conversion.py::_finish` | fixed (§16.1) | |
| F130 | 2026-12-08 | bug | `run_backfill_face_timestamps` gives InsightFace RGB frames (`_extract_frame_rgb`), but InsightFace expects BGR (the faces processor converts first), so re-detection runs on swapped channels and matches fewer stored boxes: 189 of 200 fixture faces matched instead of 197 | `tasks/backfill.py` | fixed (§16.1) | |
| F131 | 2026-12-08 | quirk | Duplicates: merging two groups leaves the emptied `duplicategroup` row behind; the near-duplicate video pass includes derived media; images only group on identical hashes (the threshold applies to videos); every status update (`_update_task_status`, also `completed`) resets `started_at`, so a finished task's start time is its finish time, and a cancelled run keeps `finished_at` unset | `tasks/duplicates.py`, `processors/duplicates.py` | replicate | |
| F132 | 2026-12-08 | quirk | `build_events`: the old events are wiped in the first commit, so a cancel leaves a partial event set; `processed` is only saved every 50 events; a media with two EXIF rows appears twice in the join and its second `EventMediaLink` fails the whole task (IntegrityError); an empty city counts as a city in the title; `geocode_places` has no ORDER BY (harmless) | `tasks/organize.py` | replicate | |
| F133 | 2026-12-08 | quirk | Conversion/export: `run_convert_media` with a missing task or media returns and leaves the task `pending`; a cancelled conversion is recorded as failure "Conversion cancelled."; `replace_original` on Windows overwrites `UPPER.MP4` in place but stores `UPPER.mp4`; neither moves the XMP sidecar or thumbnails with the file; neither takes the heavy-write lock; GIFs count as videos and are converted; failure texts of OS errors differ (`[WinError 2] …` vs Rust's `… (os error 2)`) | `conversion.py`, `tasks/conversion.py`, `tasks/export.py` | replicate (texts: accept) | |
| F134 | 2026-12-08 | quirk | Backfills: both mark the task running before anything else and never reset `processed`; the quality backfill runs outside the lock until it starts rating; the timestamp backfill takes no lock; faces whose stored box is unusable keep NULL forever and are fetched again by every run; videos whose file is gone are skipped (faces stay NULL); the frame grab has no timeout (Rust: 600 s) | `tasks/backfill.py` | replicate | |
| F135 | 2026-12-08 | quirk | `merge_similar_persons` re-queries its 50 candidates after every merge and merges one pair at a time: on the Full copy Python made about 1 merge per second (9,618 merges in the CW and HDBSCAN runs), and the whole CW task took 2.7 h (Rust 1.5 h with the same algorithm) | `tasks/person_merging.py` | replicate; later L5 | |

### 16.1 Fixed in the rebuild
_Python bugs the Rust port deliberately does not carry over (§0.4). Newest at the bottom. "Check" says how parity still proves the rest of the behavior. These are user-visible differences to mention in the cutover release notes (P7)._

| Finding | Date | What Rust does instead | User-visible effect | Check | Where |
|---|---|---|---|---|---|
| F84 | 2026-12-07 | `frame_sample_timestamps` no longer appends the duration as an extra sample | None in results (that sample never decoded and was dropped); each frame-split video saves one batch miss and one retry ffmpeg process | `split_frames_match_python` identical (122/122 frames and thumbnails); unit test `frame_sample_timestamps_like_python` | `omoide-media::video` |
| F85 | 2026-12-07 | `HistogramDetector` keeps frame 0 as the reference, so `min_scene_len` (500 frames) counts from the start of the video | A first cut between frame 500 and the first processed frame + 500 (503 with the default frame skip of 2) is now detected | Generator `dump_video_fixtures.py` patches the Python detector the same way (`fixed` block); identical on the fixtures (no cut falls in that window); boundary covered by unit test `detector_measures_min_len_from_frame_zero` | `omoide-media::video` |
| F89 | 2026-12-07 | `get_thumb_folder` ignores subfolders whose name isn't a number | A stray non-numeric folder no longer breaks every thumbnail of that kind | Unit test `folder_rotation`; the generator records Python's `ValueError` | `omoide-media::thumbnails` |
| F90 | 2026-12-07 | Photos ≤ 360 px wide keep their size; videos are scaled with `min(360, iw)` | Small images/videos get thumbnails at native size instead of upscaled to 360 px wide; very tall narrow images get a thumbnail at all | Generator patches Python the same way (`fixed` block: `thumbnail` skipped, ffmpeg filter swapped); 14 affected items byte-identical | `omoide-media::thumbnails` |
| F91 | 2026-12-07 | `I;16` images are resampled without the `reduce()` step | Large 16-bit grayscale images get a thumbnail | Generator runs Python's `thumbnail` with `reducing_gap=None` for `I;16` (`fixed` block); byte-identical | `omoide-media::thumbnails` |
| F94 | 2026-12-07 | Trailing NULs are stripped from EXIF text; trailing spaces from make/model (empty → `None`) | Camera make/model padded with NULs or spaces match their clean spelling | Generator patches Python (`fixed` block, `_read_image_exif`); 178 records identical | `omoide-media::exif` |
| F95 | 2026-12-07 | EXIF text that is valid UTF-8 is decoded as UTF-8, otherwise Latin-1 | Non-ASCII camera names display correctly | Same `fixed` block | `omoide-media::exif` |
| F96 | 2026-12-07 | A multi-value `ISOSpeedRatings` takes its first value | Such photos keep their date, camera and GPS | Same `fixed` block | `omoide-media::exif` |
| F97 | 2026-12-07 | A video without a model gets `None` | Videos without a camera model group with other unknown cameras | Same `fixed` block (`or None`) | `omoide-media::exif` |
| F98 | 2026-12-07 | A bad EXIF value drops only its own field: NaN (`0/0` rationals) or non-numeric ISO/exposure/aperture/focal length → `None`; a GPS coordinate with 1–3 finite parts is used (missing parts = 0), otherwise or beyond ±90/±180 that coordinate is `None`; an unparsable video date → no timestamp | No more `"nan"`/`"Fnan"` in the camera info; photos with an odd GPS block or video date keep the rest of their EXIF (date, camera) | Same `fixed` block (`_to_decimal`, `dateutil` patched); crafted extras `gps_two_parts`, `gps_out_of_range`, `gps_no_fix`, `zero_den`; unit test for the video date | `omoide-media::exif` |
| F99 | 2026-12-07 | RAW EXIF is read from the RAW file itself, not from LibRaw's synthetic header in the preview | RAW files show the camera's own make/model (same as its JPEGs: `SONY`, `Canon EOS 200D`), the original capture time and the 35 mm focal length; existing RAW rows imported by Python keep the old spelling until re-read | Generator's `fixed` pass gives Python the container EXIF (`Exif.load` on the TIFF); `taken_fixed` likewise | `omoide-media::exif` |
| F100 | 2026-12-07 | XMP export writes a non-favorite's own rating (favorites still at least 1) | A rating no longer turns into 0 in the sidecar just because the photo isn't a favorite (un-favoriting still sets the rating to 0 in the app) | XMP generator patches `_set` for `xmp:Rating`; 131 cases identical | `omoide-media::xmp` |
| F103 | 2026-12-07 | GPS goes into JPEG/WebP EXIF and PNG `eXIf` by a lossless edit (existing bytes kept, new GPS IFD and IFD0 copy appended); all other formats get the location in their XMP sidecar, like RAW | Setting a location no longer destroys animations, TIFF pages, HEIC quality, PNG text/EXIF or JPEG maker notes; GIF/TIFF/BMP/HEIC/videos now keep their location (in the sidecar, read back on the next scan) instead of losing it or failing | Generator `dump_geotag_fixtures.py`: GPS read back identical to Python on 33 file cases, all 486 original EXIF fields preserved, JPEG scan data/pixels identical; sidecar formats compared with Python's RAW branch applied to them (12 cases); damage of unpatched Python recorded | `omoide-media::geotag` |
| F105 | 2026-12-07 | The fallback profile face uses the box area `w·h` | A person without embeddings gets their largest face as profile picture | `omoide-db` test `profile_fallback_uses_box_area` (Python's reading would pick another face) | `omoide-db::repo::persons` |
| F106 | 2026-12-07 | Clears a person's profile face reference before deleting an unassigned face, then re-selects the profile | Re-running face detection on such a media no longer fails | Faces part of P3-6 | `omoide-db::repo::faces` |
| F107 | 2026-12-07 | The embedding extractor loads CLIP on first use when forced on | `run_processor/embedding_extractor` works with the processor disabled in the settings | — | `omoide-tasks::processors::embedding` |
| F108 | 2026-12-07 | Forced/paged runs end at `total = processed`; a processor error is logged per media and the task goes on; each media is processed once per task (a batch of only already-processed media ends the loop) | Progress no longer stops at 50 %; one bad file no longer fails a whole run; no endless loop on media a processor can't finish | `processing` test: forced EXIF task row 158/158 (Python 158/316) | `omoide-tasks::media_processing` |
| F111 | 2026-12-07 | Face crops narrower than 320 px keep their size; wider ones are downscaled to 320 px as before (LANCZOS, reducing gap 2.0, JPEG q85 progressive) | Small faces are no longer blown up into blurry 320 px thumbnails (and the files get smaller) | `processing` parity test: Python's thumbnails are 320 px wide, the port's keep the crop width. No fixture crop is ≥ 320 px, so the downscaled bytes are untested against Pillow | `omoide-media::thumbnails::face_thumbnail_jpeg` |
| F113 | 2026-12-08 | A scan or cleanup cancelled while it waits for the heavy-write lock ends as cancelled without writing (the scan still links derivatives); the cleanup also stops after the current batch of 200 when cancelled | Cancelling a queued scan or cleanup takes effect; no more writes without the lock | `omoide-tasks` test `scan_cancelled_while_waiting_for_the_lock` | `omoide-tasks::{scan, maintenance}` |
| F114 | 2026-12-08 | The grace period compares the stored missing time as UTC | Auto cleanup without review deletes media missing longer than the grace period instead of crashing the cleanup (and the auto-scan behind it) | Generator patches `maintenance.datetime` to naive UTC (`python_bugs` records the unpatched `TypeError`); `scan` parity steps `grace`/`no_grace`; `missing_decisions` unit test | `omoide-tasks::maintenance` |
| F115 | 2026-12-08 | The skipped cleanup step of the chain is marked completed | Auto-scan runs at its configured interval with default settings (Python: at most every 6 h); no cleanup task stuck in `pending` | `omoide-tasks` test `chain_scans_and_processes` | `omoide-tasks::pipeline` |
| F121 | 2026-12-08 | The leftover matching pass recalculates the `appearance_count` of the persons it assigned faces to | Persons show their real number of photos right after clustering; merges compare current counts | Generator `dump_clustering_fixtures.py` wraps `_bulk_assign_faces_to_persons` the same way; `clustering` parity test; `omoide-tasks` test `clusters_matches_and_links_persons` | `omoide-tasks::person_clustering` |
| F125 | 2026-12-08 | A cancel during hash generation ends the duplicate search as cancelled (no grouping); a cancel while waiting for the lock ends it without writing | Cancelling "Find duplicates" stops it | Unit tests; `duplicates` parity test (uncancelled runs identical) | `omoide-tasks::duplicates` |
| F126 | 2026-12-08 | `compute_blur_scores` marks the task running with its start time and records the finish time; a cancel while waiting for the lock ends it cancelled | The blur task shows as running and has times | `blur_scores` parity test compares status and counts | `omoide-tasks::blur_scores` |
| F127 | 2026-12-08 | `build_events` and `geocode_places` cancelled while waiting for the lock end as cancelled without writing | Cancelling a waiting events/places task cancels it | `organize` parity test (uncancelled runs identical) | `omoide-tasks::organize` |
| F129 | 2026-12-08 | A finished single-video conversion ends at `processed = 100` | The task list shows 100 % for a completed conversion | Generator `dump_conversion_fixtures.py` commits the 100 before `_finish`; `conversion` parity test step `single` | `omoide-tasks::conversion` |
| F130 | 2026-12-08 | The timestamp backfill detects on frames in the channel order the faces pipeline uses | More video faces get their timestamp (197 instead of 189 of 200 on the fixture), fewer are marked unresolvable | Generator `dump_backfill_fixtures.py` hands InsightFace BGR frames; `backfill` parity test, 301/301 timestamps | `omoide-tasks::backfill` |

**Still replicated, to review under the 2026-12-07 rule** (decide per finding when its module is next touched; fixing an already-ported one means patching its generator too): F4, F6, F7, F25, F39, F40, F41, F66, F67, F80 (see their rows above; F39/F40 are response shapes the frontend reads, F66/F67/F80 already have a "fix later" plan).
