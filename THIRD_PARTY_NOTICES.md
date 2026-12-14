# Third-party notices

Omoide's Rust desktop application and Docker images include or use components
under their own terms. The exact versions, features and native libraries
depend on the artifact. The linked notices identify the upstream projects.
Keep the original license and notice files with artifacts that redistribute
their binaries.

## Rust and frontend

| Component | Terms and source |
| --- | --- |
| Dioxus, Wry and Tao | MIT or Apache-2.0 for Dioxus. Consult the platform WebView integration crates and OS runtime terms for each desktop target. [Dioxus licenses](https://github.com/DioxusLabs/dioxus) ? [Wry](https://github.com/tauri-apps/wry) ? [Tao](https://github.com/tauri-apps/tao) |
| Axum, Tokio, SQLx, serde and image | These are Rust dependencies locked in `rust/Cargo.lock`. The lockfile and Cargo metadata identify the selected versions and license expressions for each target and feature set. |
| SQLite and sqlite-vec | SQLite is in the public domain. sqlite-vec is available under MIT or Apache-2.0. [SQLite copyright](https://www.sqlite.org/copyright.html) ? [sqlite-vec](https://github.com/asg017/sqlite-vec) |
| ONNX Runtime and the Rust `ort` bindings | ONNX Runtime uses MIT and ships third-party notices for the native build. `ort` is MIT or Apache-2.0. [ONNX Runtime license](https://github.com/microsoft/onnxruntime/blob/main/LICENSE) ? [ONNX Runtime third-party notices](https://github.com/microsoft/onnxruntime/blob/main/ThirdPartyNotices.txt) ? [ort](https://github.com/pykeio/ort) |
| Leaflet and AntV G6 | The bundled JavaScript distributions have their original licenses in `rust/crates/omoide-web/assets/vendor/leaflet` and `rust/crates/omoide-web/assets/vendor/g6`. |

The desktop and Docker build procedures are in [the desktop packaging guide](rust/desktop/README.md) and [the Rust runtime guide](rust/README.md).
For each produced artifact, retain its native library manifest, the license
files selected with the actual package versions, and the notices that
accompany bundled dependencies of those libraries.

## Native codecs and runtimes

- Desktop packages include the platform ONNX Runtime libraries. Windows
  packages may also include DirectML and Microsoft C/C++ redistributable
  components. The app uses the native WebView on each supported platform.
  [DirectML distribution](https://learn.microsoft.com/windows/ai/directml/dml-version-history) ?
  [ONNX Runtime](https://github.com/microsoft/onnxruntime)
- Desktop packaging uses libheif 1.23.6 native libraries from the pinned
  pillow-heif wheel for each platform. Preserve the wheel's notices for
  libheif and its bundled codecs and support libraries. The Docker build
  compiles libheif with libde265 and ships the libheif license alongside the
  Ubuntu decoder packages. [libheif terms](https://github.com/strukturag/libheif/blob/master/COPYING) ?
  [libde265](https://github.com/strukturag/libde265)
- The application uses libjpeg-turbo through the Rust `turbojpeg` bindings.
  Upstream's notice covers the IJG, BSD and zlib portions. [libjpeg-turbo license](https://github.com/libjpeg-turbo/libjpeg-turbo/blob/main/LICENSE.md)
- The Docker runtime installs Ubuntu's FFmpeg from the package manager.
  Desktop FFmpeg and FFprobe come from an explicit path, the system, or a
  downloaded build. License and source requirements depend on the build
  and its enabled components. For redistribution, retain the package
  notices under `/usr/share/doc` and identify the corresponding FFmpeg binary
  and source. [FFmpeg legal and licensing information](https://ffmpeg.org/legal.html)
- The GPU image uses `nvidia/cuda:13.0.2-cudnn-runtime-ubuntu24.04` with
  TensorRT 10.14.1.48. These NVIDIA runtime components have their own
  distribution terms. CUDA 13's minor-version compatibility starts at
  the R580 driver branch. CUDA 13.0 Update 2 ships with Linux driver
  580.95.05, which is the reference driver version for this image.
  [NVIDIA CUDA image terms](https://hub.docker.com/r/nvidia/cuda) ?
  [CUDA 13.0.2 release notes](https://docs.nvidia.com/cuda/archive/13.0.2/cuda-toolkit-release-notes/index.html)

## Model weights

The desktop and Docker build recipes obtain weights at runtime. The software
licenses above apply independently from the terms of each weight file.

- **CLIP** uses OpenCLIP exports hosted by Immich. The application pins the
  repository and revision in [the model catalog](rust/crates/omoide-config/src/schema.rs).
  Review the terms of both the export and the underlying pretrained weights
  before including them in a redistribution.
  [XLM-R Base ViT-B-32](https://huggingface.co/immich-app/XLM-Roberta-Base-ViT-B-32__laion5b_s13b_b90k) ?
  [ViT-B-32](https://huggingface.co/immich-app/ViT-B-32__laion2b-s34b-b79k) ?
  [ViT-L-14](https://huggingface.co/immich-app/ViT-L-14__laion2b-s32b-b82k) ?
  [XLM-R Large ViT-H-14](https://huggingface.co/immich-app/XLM-Roberta-Large-ViT-H-14__frozen_laion5b_s13b_b90k)
- **InsightFace** supplies the `buffalo_l` and `buffalo_s` model packs.
  Its source code uses MIT. Upstream restricts the published pretrained
  weights to noncommercial research and directs licensing requests for
  `buffalo_l` to its model licensing contact. Omoide does not bundle
  these weights: it downloads them from InsightFace's `model-zoo` release
  on first use, under InsightFace's terms, and Configuration → Face
  Recognition links to those terms. Omoide itself is non-commercial.
  [InsightFace model terms](https://github.com/deepinsight/insightface#license)
- **RAM++** uses the pinned ONNX conversion of Recognize Anything Plus.
  Review the conversion's terms and the original model terms when
  redistributing weights.
  [Pinned RAM++ export](https://huggingface.co/AX1Y2JP/recognize-anything-plus-model-ONNX/tree/aa4ee9c6e449e9dd8b20580a938d24b38dd5fcfb) ?
  [Recognize Anything](https://github.com/xinyu1205/recognize-anything)
