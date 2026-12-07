#!/usr/bin/env bash
# P2-0 GPU smoke test: CLIP, ArcFace, SCRFD and RAM++ on TensorRT + CUDA
# inside a CUDA 13 container. Needs Docker with the NVIDIA runtime and a
# driver that supports CUDA 13.
#
#   rust/tools/gpu-smoke/run.sh [models_dir]
#
# models_dir defaults to the dev profile's model cache (%APPDATA%/omoide/models
# on Windows, ~/.config/omoide/models elsewhere). It is mounted read-write:
# TensorRT keeps its engine cache in <model dir>/tensorrt/, as the app does.
# The first run builds the engines (~20 s per model), later runs load them.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
rust_dir="$(cd "$here/../.." && pwd)"
models="${1:-${APPDATA:+$APPDATA/omoide/models}}"
models="${models:-$HOME/.config/omoide/models}"
image=omoide-gpu-smoke

docker build -t "$image" "$here"

# Git Bash on Windows: keep docker from rewriting the container paths.
export MSYS_NO_PATHCONV=1
docker run --rm --gpus all \
  -v "$rust_dir:/src:ro" \
  -v "$models:/models" \
  -v omoide-gpu-smoke-target:/target \
  -v omoide-gpu-smoke-registry:/usr/local/cargo/registry \
  -v omoide-gpu-smoke-ort:/root/.cache/ort.pyke.io \
  -e CARGO_TARGET_DIR=/target \
  -e OMOIDE_TEST_MODELS_DIR=/models \
  -e RUST_LOG=${RUST_LOG:-info} \
  "$image" \
  cargo test --locked -p omoide-ml --features cuda,tensorrt --test session -- --nocapture --test-threads=1
