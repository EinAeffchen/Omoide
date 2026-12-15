# syntax=docker/dockerfile:1.7
# Build from the repository root: docker build -f rust/Dockerfile .
# The root Dockerfile uses this same Rust build and runtime.
ARG RUST_VERSION=1.99.1
ARG OMOIDE_BUILD_FLAVOR=cpu
ARG CUDA_IMAGE=nvidia/cuda:13.0.2-cudnn-runtime-ubuntu24.04
FROM --platform=$BUILDPLATFORM rust:${RUST_VERSION}-bookworm AS tools
ARG BUILDARCH
RUN apt-get update && apt-get install -y --no-install-recommends \
      cmake nasm pkg-config libssl-dev python3 gcc-aarch64-linux-gnu g++-aarch64-linux-gnu \
 && rm -rf /var/lib/apt/lists/*
WORKDIR /src/rust
ENV CARGO_BUILD_JOBS=2

# Official release archives; checksums from their GitHub release metadata.
RUN set -eu; \
    case "$BUILDARCH" in \
      amd64) arch=x86_64; dx_sha=44c195b7e73951c722ca0a87d6acef2b7ccf2cb7910fbb8cd1f0f7fd9f15cf04; \
             binaryen_sha=2dc9c7813f5375db93d96ead4b78222fcc3e2677bbb832297af4797782a37489 ;; \
      arm64) arch=aarch64; dx_sha=be478ffa02973a11dae486f2b08eb303a93a743edbbf86555f8513623a0a8b90; \
             binaryen_sha=89c07ea56faf38d0fbecf36ca8ec0721756716185f265b568e133d427f299bf8 ;; \
      *) echo "Unsupported build architecture: $BUILDARCH"; exit 1 ;; \
    esac; \
    curl -fsSL "https://github.com/DioxusLabs/dioxus/releases/download/v0.7.11/dx-${arch}-unknown-linux-gnu.tar.gz" -o /tmp/dx.tar.gz; \
    echo "$dx_sha  /tmp/dx.tar.gz" | sha256sum -c -; \
    tar -xzf /tmp/dx.tar.gz -C /usr/local/bin; \
    curl -fsSL "https://github.com/WebAssembly/binaryen/releases/download/version_133/binaryen-version_133-${arch}-linux.tar.gz" -o /tmp/binaryen.tar.gz; \
    echo "$binaryen_sha  /tmp/binaryen.tar.gz" | sha256sum -c -; \
    mkdir /opt/binaryen; \
    tar -xzf /tmp/binaryen.tar.gz --strip-components=1 -C /opt/binaryen; \
    rm /tmp/dx.tar.gz /tmp/binaryen.tar.gz
ENV PATH=/opt/binaryen/bin:$PATH
RUN rustup target add wasm32-unknown-unknown x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu \
 && cargo install cargo-chef --locked --version 0.1.78

FROM tools AS planner
COPY rust/ /src/rust/
RUN cargo chef prepare --recipe-path /recipe.json

# The official dx 0.7.11 Linux binary needs glibc 2.39 (Ubuntu 24.04).
# ONNX Runtime's static prebuilts also need the newer Ubuntu libc at link time.
FROM --platform=$BUILDPLATFORM ubuntu:24.04 AS web
RUN apt-get update && apt-get install -y --no-install-recommends \
      build-essential pkg-config libssl-dev python3 ca-certificates curl \
 && rm -rf /var/lib/apt/lists/*
COPY --from=tools /usr/local/cargo/bin/ /usr/local/cargo/bin/
COPY --from=tools /usr/local/bin/dx /usr/local/bin/dx
COPY --from=tools /usr/local/rustup/ /usr/local/rustup/
COPY --from=tools /opt/binaryen/ /opt/binaryen/
ENV RUSTUP_HOME=/usr/local/rustup CARGO_HOME=/usr/local/cargo \
    PATH=/opt/binaryen/bin:/usr/local/cargo/bin:$PATH CARGO_BUILD_JOBS=2
WORKDIR /src/rust
COPY rust/ /src/rust/
COPY scripts/rust_port/build_web.py /src/scripts/rust_port/build_web.py
RUN --mount=type=cache,id=omoide-web-registry,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,id=omoide-web-git,target=/usr/local/cargo/git,sharing=locked \
    --mount=type=cache,id=omoide-web,target=/src/rust/target,sharing=locked \
    python3 /src/scripts/rust_port/build_web.py \
 && mkdir -p /out/web \
 && cp -a target/dx/omoide-web/release/web/public/. /out/web/

# Reuse the completed web stage: this also serializes web/native compilation.
FROM web AS backend
ARG TARGETARCH
ARG BUILDARCH
ARG OMOIDE_BUILD_FLAVOR
ENV CARGO_BUILD_JOBS=1
RUN case "$BUILDARCH/$TARGETARCH" in \
      amd64/arm64) packages="gcc-aarch64-linux-gnu g++-aarch64-linux-gnu" ;; \
      arm64/amd64) packages="gcc-x86-64-linux-gnu g++-x86-64-linux-gnu" ;; \
      *) packages="" ;; esac; \
    apt-get update && apt-get install -y --no-install-recommends cmake nasm $packages \
      && rm -rf /var/lib/apt/lists/*
ENV CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=x86_64-linux-gnu-gcc \
    CC_x86_64_unknown_linux_gnu=x86_64-linux-gnu-gcc \
    CXX_x86_64_unknown_linux_gnu=x86_64-linux-gnu-g++ \
    CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc \
    CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc \
    CXX_aarch64_unknown_linux_gnu=aarch64-linux-gnu-g++
COPY --from=planner /recipe.json /recipe.json
RUN --mount=type=cache,id=omoide-registry-${TARGETARCH},target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,id=omoide-git-${TARGETARCH},target=/usr/local/cargo/git,sharing=locked \
    --mount=type=cache,id=omoide-native-${TARGETARCH}-${OMOIDE_BUILD_FLAVOR},target=/src/rust/target,sharing=locked \
    set -eu; \
    case "$TARGETARCH" in amd64) target=x86_64-unknown-linux-gnu ;; arm64) target=aarch64-unknown-linux-gnu ;; *) exit 1 ;; esac; \
    case "$OMOIDE_BUILD_FLAVOR" in cpu) set -- ;; gpu) set -- --features gpu ;; *) echo 'Expected cpu or gpu build flavor'; exit 1 ;; esac; \
    cargo chef cook --locked --release --recipe-path /recipe.json --package omoide-server --target "$target" "$@"
COPY rust/ /src/rust/
COPY LICENSE.md /src/LICENSE.md
RUN --mount=type=cache,id=omoide-registry-${TARGETARCH},target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,id=omoide-git-${TARGETARCH},target=/usr/local/cargo/git,sharing=locked \
    --mount=type=cache,id=omoide-native-${TARGETARCH}-${OMOIDE_BUILD_FLAVOR},target=/src/rust/target,sharing=locked \
    set -eu; \
    case "$TARGETARCH" in amd64) target=x86_64-unknown-linux-gnu ;; arm64) target=aarch64-unknown-linux-gnu ;; *) exit 1 ;; esac; \
    case "$OMOIDE_BUILD_FLAVOR" in cpu) set -- ;; gpu) set -- --features gpu ;; *) exit 1 ;; esac; \
    cargo build --locked --release --package omoide-server --target "$target" "$@"; \
    mkdir -p /out; \
    cp "target/$target/release/omoide-server" /out/; \
    # ort providers, when present, are symlinks into its build cache (F77).
    find "target/$target/release" -maxdepth 1 -name '*.so*' -exec cp -L '{}' /out/ ';'; \
    if [ "$OMOIDE_BUILD_FLAVOR" = gpu ]; then \
      test -s /out/libonnxruntime_providers_cuda.so; \
      test -s /out/libonnxruntime_providers_tensorrt.so; fi; \
    ${target%%-unknown*}-linux-gnu-strip /out/omoide-server

# Optional test executable; it runs against the production runtime libraries.
FROM backend AS gpu-test-builder
RUN --mount=type=cache,id=omoide-registry-${TARGETARCH},target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,id=omoide-git-${TARGETARCH},target=/usr/local/cargo/git,sharing=locked \
    --mount=type=cache,id=omoide-native-${TARGETARCH}-${OMOIDE_BUILD_FLAVOR},target=/src/rust/target,sharing=locked \
    set -eu; test "$OMOIDE_BUILD_FLAVOR" = gpu; \
    case "$TARGETARCH" in amd64) target=x86_64-unknown-linux-gnu ;; arm64) target=aarch64-unknown-linux-gnu ;; *) exit 1 ;; esac; \
    cargo test --locked --release --package omoide-ml --features cuda,tensorrt \
      --test session --test tensorrt_fp16 --no-run --target "$target" --message-format json > /tmp/test-artifacts.jsonl; \
    cargo test --locked --release --package parity --features omoide-ml/cuda,omoide-ml/tensorrt \
      --test tagging_eval --no-run --target "$target" --message-format json >> /tmp/test-artifacts.jsonl; \
    python3 -c 'import json,shutil; rows=[json.loads(line) for line in open("/tmp/test-artifacts.jsonl")]; names={"session":"check-gpu-sessions","tensorrt_fp16":"check-tensorrt-fp16","tagging_eval":"check-tagging-eval"}; exes={r["target"]["name"]:r["executable"] for r in rows if r.get("reason")=="compiler-artifact" and r.get("target",{}).get("name") in names and r.get("executable")}; assert sorted(exes)==sorted(names),exes; [shutil.copy2(e,"/out/"+names[n]) for n,e in exes.items()]'

# Match the reference decoder's color conversion (F82); Ubuntu's 1.17 differs.
# Native target compilation keeps CMake's codec discovery architecture-correct.
FROM tools AS heif-source
RUN curl -fsSL https://github.com/strukturag/libheif/releases/download/v1.23.6/libheif-1.23.6.tar.gz -o /tmp/heif.tar.gz \
 && echo '4484346dc5995319dbc11e3a1c35d0a2ec46511ce370900869337fd2c7033125  /tmp/heif.tar.gz' | sha256sum -c - \
 && mkdir /heif-src && tar -xzf /tmp/heif.tar.gz --strip-components=1 -C /heif-src

FROM ubuntu:24.04 AS heif
ARG TARGETARCH
RUN apt-get update && apt-get install -y --no-install-recommends \
      build-essential cmake pkg-config libde265-dev ca-certificates curl \
 && rm -rf /var/lib/apt/lists/*
COPY --from=heif-source /heif-src/ /src/
RUN --mount=type=cache,id=omoide-heif-1.23.6-${TARGETARCH},target=/build,sharing=locked \
    cmake -S /src -B /build -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX=/opt/heif \
      -DBUILD_TESTING=OFF -DWITH_EXAMPLES=OFF -DENABLE_PLUGIN_LOADING=OFF \
      -DWITH_LIBDE265=ON -DWITH_LIBDE265_PLUGIN=OFF -DWITH_X265=OFF \
      -DWITH_AOM_DECODER=OFF -DWITH_AOM_ENCODER=OFF -DWITH_DAV1D=OFF \
      -DWITH_LIBSHARPYUV=OFF \
 && cmake --build /build --parallel 4 \
 && cmake --install /build \
 && mkdir -p /opt/heif/licenses && cp /src/COPYING /opt/heif/licenses/libheif-COPYING

FROM ubuntu:24.04 AS runtime-cpu-base
ENV LD_LIBRARY_PATH=/usr/local/lib

FROM ${CUDA_IMAGE} AS runtime-gpu-base
ARG TENSORRT_VERSION=10.14.1.48-1+cuda13.0
RUN apt-get update && apt-get install -y --no-install-recommends \
      libnvinfer10=${TENSORRT_VERSION} \
      libnvinfer-plugin10=${TENSORRT_VERSION} \
      libnvonnxparsers10=${TENSORRT_VERSION} \
 && rm -rf /var/lib/apt/lists/*
ENV NVIDIA_DRIVER_CAPABILITIES=compute,utility,video

FROM runtime-${OMOIDE_BUILD_FLAVOR}-base AS runtime
ARG OMOIDE_BUILD_FLAVOR
ARG APP_UID=1000
ARG APP_GID=1000
ARG APP_VERSION=
RUN apt-get update && apt-get install -y --no-install-recommends \
      ffmpeg libde265-0 ca-certificates libgomp1 curl \
 && rm -rf /var/lib/apt/lists/* \
 && (if id ubuntu > /dev/null 2>&1; then userdel ubuntu; fi) \
 && groupadd --gid ${APP_GID} appgroup \
 && useradd --uid ${APP_UID} --gid appgroup --create-home --shell /bin/sh appuser \
 && mkdir -p /app/data /app/media /app/lib \
 && chown appuser:appgroup /app/data /app/media
WORKDIR /app
ENV IS_DOCKER=true DATA_DIR=/app/data \
    OMOIDE_VERSION=${APP_VERSION} OMOIDE_BUILD_FLAVOR=${OMOIDE_BUILD_FLAVOR} \
    OMOIDE_GPU_BUILD=${OMOIDE_BUILD_FLAVOR} OMOIDE_FFMPEG_VARIANT=${OMOIDE_BUILD_FLAVOR} \
    LD_LIBRARY_PATH=/app:/app/lib:${LD_LIBRARY_PATH}
# Static ORT resolves provider libraries under /app, independently of ld.so.
COPY --from=backend /out/ /app/
COPY --from=heif /opt/heif/lib/ /app/lib/
COPY --from=heif /opt/heif/licenses/ /usr/share/doc/omoide/
RUN ln -s /app/omoide-server /usr/local/bin/omoide-server
COPY --from=web /out/web/ /app/static/
COPY LICENSE.md THIRD_PARTY_NOTICES.md THIRD_PARTY_LICENSES.md /usr/share/doc/omoide/
USER appuser
EXPOSE 8123
STOPSIGNAL SIGINT
HEALTHCHECK --interval=30s --timeout=5s --start-period=60s --retries=3 \
    CMD curl --fail --silent http://127.0.0.1:8123/ > /dev/null || exit 1
ENTRYPOINT ["omoide-server"]
CMD ["--host", "0.0.0.0", "--port", "8123"]

# Explicit --target gpu-validation only; no test tooling ships in the release.
FROM runtime AS gpu-validation
COPY --from=gpu-test-builder /out/check-gpu-sessions /out/check-tensorrt-fp16 /out/check-tagging-eval /app/
HEALTHCHECK NONE
ENTRYPOINT ["/app/check-gpu-sessions"]
CMD ["--nocapture", "--test-threads=1"]

FROM runtime AS release
