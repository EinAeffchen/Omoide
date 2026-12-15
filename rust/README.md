# Omoide: Rust application

The Rust/Dioxus rewrite of Omoide. The plan, task board and progress log live in
[`docs/rust-port/PLAN.md`](../docs/rust-port/PLAN.md); read it before working here.

**Build and run locally** (from the repository root; works in cmd, PowerShell and Git Bash):

```sh
make rust-tools      # show cargo, dx, wasm-bindgen, wasm-opt, nasm and the runtime DLLs in use
make rust-fetch      # Windows: download the pinned tools and DLLs into out/tools/ (also done on demand)
make rust-desktop    # release web bundle + desktop app, staged in out/desktop/<timestamp>/app/
make rust-run        # start the newest staged app on your default profile
make rust-dev        # after frontend edits: fast debug web build, served by the staged app
make rust-check      # WASM clippy + omoide-web unit tests
```

The targets call `cargo xtask` ([`tools/xtask`](tools/xtask)), so building
needs only Rust; from `rust/` you can run `cargo xtask <command>` directly.
`CONFIG_DIR=<folder>` runs another configuration directory. On Windows the
build downloads SHA-256-pinned copies of the web tools, NASM, ONNX Runtime
1.24.4 with DirectML and libheif 1.23.6 into `out/tools/` on first use; override
the DLL folders with `ORT_DIR` / `HEIF_DIR`, or set `ORT_STATIC=1` to link ONNX
Runtime statically. `make rust-tools` prints the `ORT_DYLIB_PATH` and
`OMOIDE_LIBHEIF_PATH` values for tests built with `omoide-ml/load-dynamic`.
Details: [`desktop/README.md`](desktop/README.md).

JPEG SIMD is required for native builds. Install `nasm` and CMake on Linux
or Intel macOS; Apple Silicon uses NEON. Windows desktop builds provision
SHA-256-verified portable NASM 2.16.03 under `out/tools/`, without a system
installation. Before direct Windows Cargo commands, run `make rust-tools`
and add the printed `nasm` directory to that shell's `PATH`.
Offline desktop builds require that verified cache to exist already.

| Crate | Role |
|---|---|
| `crates/omoide-types` | API request/response types shared by server and web (native + wasm32) |
| `crates/omoide-config` | `config.yaml`, profiles, env overrides |
| `crates/omoide-db` | SQLite via sqlx, migrations, statically linked sqlite-vec |
| `crates/omoide-ml` | ONNX Runtime models (CLIP, faces, RAM++) and ML algorithms |
| `crates/omoide-media` | ffmpeg, decoding, thumbnails, EXIF/XMP, scene detection |
| `crates/omoide-tasks` | processors, pipeline, background tasks, scheduler |
| `crates/omoide-server` | axum server: API, static web bundle, file serving |
| `crates/omoide-web` | Dioxus web frontend (wasm32) |
| `crates/omoide-desktop` | desktop shell (tao/wry) |
| `tools/parity` | parity tests against Python reference fixtures |
| `tools/contract` | API contract replay against recorded Python responses |
| `tools/xtask` | local build helper behind the `make rust-*` targets (`cargo xtask`) |
| `tools/gpu-smoke` | GPU (TensorRT + CUDA) session tests in a CUDA 13 container (`tools/gpu-smoke/run.sh`; needs Docker with the NVIDIA runtime) |

```sh
cd rust
cargo test                       # default members (no web/desktop)
cargo clippy --all-targets -- -D warnings
cargo check -p omoide-web --target wasm32-unknown-unknown
```

The toolchain is pinned in `rust-toolchain.toml` (rustup installs it automatically).
Frontend development and deployment commands are in
[`omoide-web/README.md`](crates/omoide-web/README.md).
Parity fixtures are generated locally (see `docs/rust-port/fixtures/README.md`);
without them the parity tests skip themselves.

The native desktop preview, installer commands and isolated validation workflow
are documented in [`desktop/README.md`](desktop/README.md). P6-3 remains in
progress while native macOS/Linux and the remaining WebView checks are pending.
The hosted release workflow builds native Windows/Linux/macOS packages and
versioned multi-platform container images; see the desktop guide's hosted
release section. Run packaged apps from their complete app folder: Cargo's
`target/release` executable alone does not contain the web/native resources.

For a standalone local test system, run these commands from the repository root.
No environment file is needed. On this development machine, use the NVIDIA GPU
configuration:

```sh
docker compose -f docker-compose.rust.yml -f rust/compose.gpu.yaml up --build -d --wait
```

For a machine without an NVIDIA GPU, use the CPU image:

```sh
docker compose -f docker-compose.rust.yml up --build -d --wait
```

Open **http://localhost:18123**. Copy sample photos/videos into `rust-test/media/`
(created on startup), then scan/import them using the task manager. The folder
is writable so editing and deletion can be tested; use disposable copies.
The separate `omoide-rust-test` Compose project stores the database, settings,
thumbnails, downloaded models and TensorRT engines in its `rust-test-data` named
volume. Your existing deployment's environment file and profile are not mounted.
Initial AI processing downloads model weights and, on GPU, builds TensorRT engines;
allow additional time and several GB of disk space.

To view logs or stop the GPU setup while keeping its data:

```sh
docker compose -f docker-compose.rust.yml -f rust/compose.gpu.yaml logs -f --tail=100
docker compose -f docker-compose.rust.yml -f rust/compose.gpu.yaml down
```

Omit the GPU override for CPU commands. Set `OMOIDE_RUST_TEST_PORT` to change the
host port, or `OMOIDE_RUST_TEST_MEDIA_DIR` to mount another sample folder (on
Windows, use a path such as `D:/omoide-samples`). The port binds only to localhost.
The data volume survives `down`; adding `--volumes` deletes this test profile,
including its database and downloaded models. On Linux, the sample folder must
be writable by uid/gid 1000 (or your selected `APP_UID`/`APP_GID`).

The CPU container builds from the repository root. Both `Dockerfile` and
`rust/Dockerfile` build the same Rust application:

```sh
docker buildx build --platform linux/amd64 --load -f rust/Dockerfile -t omoide-rust:local .
docker compose -f docker-compose.yml -f rust/compose.yaml up --build -d
```

The Compose override uses the existing `.env`/`ENV_FILE`, port and media/data
mounts. Use a **disposable profile or a copy** while testing the port. The image
runs as uid/gid 1000; on Linux, make the data directory writable by that user.
`APP_UID`, `APP_GID`, `APP_VERSION` and `OMOIDE_RUST_IMAGE` can override the
defaults. The root Dockerfile builds Rust; the default Compose service pulls the
published image unless this override is added.
Published images come only from the GitHub release workflow, on ghcr.io
(`ghcr.io/einaeffchen/omoide:<version>-cpu` / `-gpu`, plus `:latest` / `:latest-gpu`
for stable releases); there is no local
publishing target and no Docker Hub image.

Build arm64 with `--platform linux/arm64` and a separate tag, or publish both
architectures with `--platform linux/amd64,linux/arm64 --push`. The backend is
cross-compiled on the build host; the shared WASM frontend also builds on the
host. The final Ubuntu 24.04 runtime provides ffmpeg; checksum-pinned libheif
1.23.6 is built for the runtime architecture to match the reference HEIC decoder. The
frontend uses pinned, checksum-verified Dioxus CLI 0.7.11 and Binaryen 133, the
`web-release` profile and the same 3 MB Brotli budget as local release builds.
BuildKit caches are separate for each backend architecture and the web build.
The web bundle finishes before native compilation starts; compiler concurrency
is limited to two jobs for the web build and one for native compilation.

The NVIDIA GPU flavor uses the same Dockerfile and Compose interface:

```sh
docker buildx build --platform linux/amd64 --build-arg OMOIDE_BUILD_FLAVOR=gpu --load -f rust/Dockerfile -t omoide-rust:gpu .
docker compose -f docker-compose.yml -f rust/compose.yaml -f rust/compose.gpu.yaml up --build -d
```

It pins CUDA 13.0.2 with cuDNN and TensorRT 10.14.1.48, enables the Rust
CUDA/TensorRT providers, and preserves NVIDIA's library search paths and video
driver capabilities. CUDA 13 requires a driver in branch **580 or newer**;
TensorRT requires a **Turing/SM 7.5 or newer** NVIDIA GPU. Docker must support
`--gpus all`. See NVIDIA's [CUDA driver compatibility](https://docs.nvidia.com/deploy/cuda-compatibility/latest/minor-version-compatibility.html)
and [TensorRT 10 support matrix](https://docs.nvidia.com/deeplearning/tensorrt/10.x.x/getting-started/support-matrix.html).
The CUDA base supports Linux amd64 and arm64 SBSA; use `--platform linux/arm64`
and a separate image tag for the latter. ARM64 GPU execution needs an ARM64
NVIDIA host; CPU emulation does not validate native GPU execution.

With `processors.prefer_gpu` enabled, TensorRT is preferred, followed by CUDA
and CPU fallback. TensorRT uses FP32 by default. Set `OMOIDE_TENSORRT_FP16=1`
in the server's process environment to opt into FP16. Generated FP16 engines
and timing caches use `tensorrt/fp16/` beside each model. FP32 uses `tensorrt/` below
`/app/data/.omoide/models`, so the existing data mount preserves them across
container replacement. First use builds the engines. Native compile caches
are separated by architecture and CPU/GPU flavor. Provider libraries are
copied as regular files under `/app`, where the static ONNX Runtime looks for
them; the server and validation executable share that layout. The GPU build
marker is `OMOIDE_BUILD_FLAVOR=gpu`; `GPU_BUILD` has no frontend/API consumer
in the Python reference, so no configuration response fields were added.

The Dockerfile-specific ignore file allows only the Rust workspace, its web
build helper, license and third-party notices into the build context. Local profiles, models,
fixtures, `.env` files and build output stay outside it. The runtime exposes
8123, `/app/data`, `/app/media` and the existing `OMOIDE_*` environment settings.
Database, thumbnails and model caches persist inside the data mount. SIGINT
allows the server to clean up tasks on container stop; the healthcheck reads
the packaged SPA without invoking model inference.

Run the reproducible Docker smoke check using the development Python venv:

```sh
python scripts/rust_port/smoke_docker.py --image omoide-rust:local
python scripts/rust_port/smoke_docker.py --image omoide-rust:arm64 --platform linux/arm64
```

It creates fresh data, media and env files under `out/docker-smoke/`, then runs
the root Compose file plus the Rust override with those explicit paths. It
checks real scans, PNG/HEIC/video thumbnails, range requests, Brotli and
identity WASM, persistence, env overrides, presentation guards and automatic
imports in presentation mode. Containers are removed; reports and synthetic
data remain. `--models <models-directory>` copies a CLIP cache into that scratch
profile and additionally verifies actual CPU processing, normalized vectors,
and text/image inference. Add `--browser` to run the existing release Chrome UI
suite against the container (install its npm dependencies first). No Python
app imports or existing profile writes. Use `--output-root <directory>` to put
the disposable profiles, copied weights and browser temporary files on a disk
with sufficient space; the default is `out/docker-smoke/`.

GPU application validation requires copied CLIP weights and an available
NVIDIA device. `--reference-report` points at a previous CPU smoke report with
a separate `database-inspection` copy; it enforces cosine similarity >= 0.999.

```sh
python scripts/rust_port/smoke_docker.py --image omoide-rust:gpu --gpu --models <models-dir> --reference-report <cpu-report.json>
```

This additionally requires real TensorRT/CUDA session logs, resolved provider
libraries and unchanged engine bytes/timestamps after replacing the container.
`--gpu-fallback` instead omits device reservations, prefers GPU in the settings
and requires successful CPU fallback. Every model read for vector inspection
uses a stopped database copy.

To run the existing CLIP visual, ArcFace, SCRFD and RAM++ CPU/GPU parity tests
inside the packaged runtime, build the optional validation image:

```sh
docker buildx build --platform linux/amd64 --build-arg OMOIDE_BUILD_FLAVOR=gpu --target gpu-validation --load -f rust/Dockerfile -t omoide-rust:gpu-validation .
python scripts/rust_port/smoke_gpu_models.py --models <models-dir> --output-root <scratch-directory>
```

The helper copies only the required model directories, excluding old TensorRT
caches. It runs all five tests twice in fresh GPU containers, rejects skipped
models or GPU fallback, requires TensorRT/CUDA for all four models, and checks
that the generated engines are reused without changes. Reports and copied
models remain in the scratch directory; containers are removed. The default
`release` image contains the server, web bundle and runtime libraries; the
validation executable is shipped only with `--target gpu-validation`.

Local P6-2 validation uses an amd64 RTX 3060 (driver 610.62): real application
inference matches CPU vectors, engines survive container replacement, and all
four models pass the packaged parity tests twice. Both amd64 and emulated
arm64 GPU images pass the full CPU-fallback smoke. Native ARM64 GPU execution
still needs validation on an ARM64 NVIDIA host.
