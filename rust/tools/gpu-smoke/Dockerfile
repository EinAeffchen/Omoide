# P2-0 GPU smoke test (docs/rust-port/PLAN.md §11.2): builds and runs the
# omoide-ml session tests with `cuda,tensorrt` on the CUDA 13 runtime base
# the GPU image will use. Run through run.sh; not the production Dockerfile (P6-2).
ARG CUDA_IMAGE=nvidia/cuda:13.0.2-cudnn-runtime-ubuntu24.04
FROM ${CUDA_IMAGE}

RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      ca-certificates curl build-essential pkg-config libssl-dev \
 && rm -rf /var/lib/apt/lists/*

# TensorRT 10 runtime for the TensorRT execution provider (from the CUDA apt
# repo the base image already has; the +cudaX.Y suffix must match the base).
ARG TENSORRT_VERSION=10.14.1.48-1+cuda13.0
RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      libnvinfer10=${TENSORRT_VERSION} \
      libnvinfer-plugin10=${TENSORRT_VERSION} \
      libnvonnxparsers10=${TENSORRT_VERSION} \
 && rm -rf /var/lib/apt/lists/*

ARG RUST_VERSION=1.99.1
ENV RUSTUP_HOME=/usr/local/rustup CARGO_HOME=/usr/local/cargo PATH=/usr/local/cargo/bin:$PATH
RUN curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain ${RUST_VERSION} \
      --component rustfmt,clippy --target wasm32-unknown-unknown \
 && chmod -R a+w ${RUSTUP_HOME} ${CARGO_HOME}

WORKDIR /src
