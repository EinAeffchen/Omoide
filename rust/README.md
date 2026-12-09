# Omoide: Rust port (work in progress)

The Rust/Dioxus rewrite of Omoide. The plan, task board and progress log live in
[`docs/rust-port/PLAN.md`](../docs/rust-port/PLAN.md); read it before working here.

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
