# Third-party notices

Omoide's desktop application and Docker images include or use components
under their own terms. This file describes what each artifact contains and
which terms apply. [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md) lists
every Rust crate compiled into Omoide, with its license text; it is generated
from `rust/Cargo.lock` by `cargo xtask licenses`. Both files, and the license
files of the native libraries, ship with every desktop package and in
`/usr/share/doc/omoide/` in the Docker images.

## What each artifact contains

| Artifact | Bundled third-party components | Obtained at runtime |
| --- | --- | --- |
| Windows desktop (NSIS installer) | Rust crates; ONNX Runtime with the DirectML provider, linked into the executable, plus `DirectML.dll`; libheif and its codec DLLs; Microsoft Visual C++ runtime (`msvcp140.dll`, `vcruntime140.dll`, `vcruntime140_1.dll`); Leaflet and AntV G6 | Model weights; FFmpeg if none is installed. Uses the system WebView2. |
| macOS desktop (DMG, Apple silicon) | Rust crates; ONNX Runtime with the CoreML provider, linked into the executable; libheif and its codec libraries; Leaflet and AntV G6 | Model weights; FFmpeg if none is installed. Uses the system WKWebView. |
| Linux desktop (AppImage, deb) | Rust crates; ONNX Runtime, linked into the executable; libheif and its codec libraries; Leaflet and AntV G6 | Model weights. Both packages use the distribution's WebKitGTK; the deb also depends on its FFmpeg. |
| Docker CPU image (`-cpu`, amd64 and arm64) | Ubuntu 24.04 base; Rust crates; ONNX Runtime; libheif 1.23.6 built from source with libde265; Ubuntu's FFmpeg; Leaflet and AntV G6 | Model weights |
| Docker GPU image (`-gpu`) | Everything in the CPU image, on NVIDIA's CUDA 13.0.2 cuDNN runtime image with TensorRT 10.14.1.48 and ONNX Runtime's CUDA and TensorRT providers | Model weights |

## Rust and frontend

| Component | Terms and source |
| --- | --- |
| Rust crates (Axum, Tokio, SQLx, serde, image, Dioxus, Wry, Tao and about 630 others) | Mostly MIT, Apache-2.0, BSD, ISC, Zlib, Unicode-3.0 and similar permissive terms. The full list and license texts are in [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md). The crates with copyleft terms are listed below. |
| SQLite and sqlite-vec | SQLite is in the public domain. sqlite-vec is MIT or Apache-2.0. [SQLite copyright](https://www.sqlite.org/copyright.html) · [sqlite-vec](https://github.com/asg017/sqlite-vec) |
| ONNX Runtime and the Rust `ort` bindings | ONNX Runtime is MIT and ships notices for its own dependencies. `ort` is MIT or Apache-2.0. [ONNX Runtime license](https://github.com/microsoft/onnxruntime/blob/main/LICENSE) · [ONNX Runtime third-party notices](https://github.com/microsoft/onnxruntime/blob/main/ThirdPartyNotices.txt) · [ort](https://github.com/pykeio/ort) |
| Leaflet and AntV G6 | BSD-2-Clause (Leaflet) and MIT (G6). The bundled distributions keep their license files in `rust/crates/omoide-web/assets/vendor/leaflet` and `rust/crates/omoide-web/assets/vendor/g6`. |

### Copyleft components

- **rawler** (LGPL-2.1), used to decode RAW photos, is statically linked
  into the Omoide executable. Its unmodified source is available from
  [crates.io](https://crates.io/crates/rawler) and
  [GitHub](https://github.com/dnglab/dnglab). Omoide's complete source,
  including `rust/Cargo.lock` with the exact rawler version, is published at
  [github.com/EinAeffchen/Omoide](https://github.com/EinAeffchen/Omoide), so
  you can rebuild Omoide with a modified rawler. You may ask the maintainers
  for the corresponding source of any released version.
- **cssparser, selectors, dtoa-short and option-ext** (MPL-2.0) are used
  unmodified. Their source is available from crates.io at the versions
  listed in [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md).
- Crates offered under a choice that includes the LGPL (such as
  `MIT OR Apache-2.0 OR LGPL-2.1-or-later`) are used under MIT.

## Native codecs and runtimes

- **ONNX Runtime and DirectML.** Desktop packages link ONNX Runtime into the
  executable. Windows packages use its DirectML build and include
  `DirectML.dll`, under Microsoft's DirectML terms.
  [DirectML](https://github.com/microsoft/DirectML) ·
  [ONNX Runtime](https://github.com/microsoft/onnxruntime)
- **Microsoft Visual C++ runtime.** Windows packages include the
  redistributable C++ runtime DLLs under the Visual Studio redistribution
  terms. [Redistributable files](https://learn.microsoft.com/cpp/windows/redistributing-visual-cpp-files)
- **libheif.** Desktop packages use the libheif 1.23.6 libraries from the
  pinned pillow-heif 1.8.1 wheel for each platform, with the wheel's notices
  for libheif and its codecs. The Docker images compile libheif 1.23.6 with
  libde265 and ship the libheif license; libde265 comes from Ubuntu.
  libheif and libde265 are LGPL-3.0, loaded as separate shared libraries
  that you can replace. [libheif](https://github.com/strukturag/libheif) ·
  [libde265](https://github.com/strukturag/libde265)
- **libjpeg-turbo** is compiled in through the Rust `turbojpeg` bindings.
  Its notice covers the IJG, BSD and zlib portions.
  [libjpeg-turbo license](https://github.com/libjpeg-turbo/libjpeg-turbo/blob/main/LICENSE.md)
- **FFmpeg.** The Docker images install Ubuntu's FFmpeg; its notices are under
  `/usr/share/doc`. Desktop packages do not include FFmpeg. The app uses a
  configured path or the system's FFmpeg, and otherwise downloads a GPL
  build on first use: [gyan.dev](https://www.gyan.dev/ffmpeg/builds/) or
  [BtbN](https://github.com/BtbN/FFmpeg-Builds) on Windows and Linux,
  [evermeet.cx](https://evermeet.cx/ffmpeg/) on macOS. Those builds come with
  their own terms and source offers. [FFmpeg legal information](https://ffmpeg.org/legal.html)
- **NVIDIA CUDA, cuDNN and TensorRT** (GPU image only). The image is based
  on `nvidia/cuda:13.0.2-cudnn-runtime-ubuntu24.04` and adds TensorRT
  10.14.1.48. These components are distributed under NVIDIA's terms.
  [NVIDIA CUDA image terms](https://hub.docker.com/r/nvidia/cuda) ·
  [CUDA 13.0.2 release notes](https://docs.nvidia.com/cuda/archive/13.0.2/cuda-toolkit-release-notes/index.html)

### GPU image requirements

- A Linux host with the NVIDIA Container Toolkit.
- An NVIDIA driver from the R580 branch or newer. CUDA 13.0 Update 2 ships
  with Linux driver 580.95.05, the reference driver for this image.
- A Turing GPU (GeForce GTX 16 / RTX 20 series) or newer. CUDA 13 no longer
  supports Maxwell, Pascal or Volta GPUs.
- Without a usable GPU, inference falls back to the CPU.

## Model weights

No model weights are bundled. They are downloaded on first use, and their
terms apply independently of the software licenses above.

- **CLIP** uses OpenCLIP exports hosted by Immich. The application pins the
  repository and revision in [the model catalog](rust/crates/omoide-config/src/schema.rs).
  Check the terms of both the export and the underlying pretrained weights
  before redistributing them.
  [XLM-R Base ViT-B-32](https://huggingface.co/immich-app/XLM-Roberta-Base-ViT-B-32__laion5b_s13b_b90k) ·
  [ViT-B-32](https://huggingface.co/immich-app/ViT-B-32__laion2b-s34b-b79k) ·
  [ViT-L-14](https://huggingface.co/immich-app/ViT-L-14__laion2b-s32b-b82k) ·
  [XLM-R Large ViT-H-14](https://huggingface.co/immich-app/XLM-Roberta-Large-ViT-H-14__frozen_laion5b_s13b_b90k)
- **InsightFace** supplies the `buffalo_l` and `buffalo_s` model packs.
  Its source code is MIT. Upstream restricts the published pretrained
  weights to non-commercial research and directs licensing requests for
  `buffalo_l` to its model licensing contact. Omoide does not bundle
  these weights: it downloads them from InsightFace's `model-zoo` release
  on first use, under InsightFace's terms, and Configuration → Face
  Recognition links to those terms. Omoide itself is non-commercial.
  [InsightFace model terms](https://github.com/deepinsight/insightface#license)
- **RAM++** uses the pinned ONNX conversion of Recognize Anything Plus.
  Check the conversion's terms and the original model terms before
  redistributing the weights.
  [Pinned RAM++ export](https://huggingface.co/AX1Y2JP/recognize-anything-plus-model-ONNX/tree/aa4ee9c6e449e9dd8b20580a938d24b38dd5fcfb) ·
  [Recognize Anything](https://github.com/xinyu1205/recognize-anything)
