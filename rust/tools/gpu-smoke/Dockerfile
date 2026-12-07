# P2-0 GPU smoke test (docs/rust-port/PLAN.md §11.2): builds and runs the
# omoide-ml session tests with `cuda,tensorrt` on the CUDA 13 runtime base
# the GPU image will use. Run through run.sh; not the production Dockerfile (P6-2).
ARG CUDA_IMAGE=nvidia/cuda:13.0.2-cudnn-runtime-ubuntu24.04
FROM ${CUDA_IMAGE}

RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      ca-certificates curl build-essential pkg-config libssl-dev \
 && rm -rf /var/lib/apt/lists/*

ARG RUST_VERSION=1.99.1
ENV RUSTUP_HOME=/usr/local/rustup CARGO_HOME=/usr/local/cargo PATH=/usr/local/cargo/bin:$PATH
RUN curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain ${RUST_VERSION} \
 && chmod -R a+w ${RUSTUP_HOME} ${CARGO_HOME}

WORKDIR /src
