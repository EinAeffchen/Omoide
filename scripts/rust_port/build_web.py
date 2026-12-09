"""Build a clean, size-checked CSR release. No app imports or profile access.

Requires the pinned dx/wasm-bindgen and wasm-opt on PATH (or DX for dx).
Only removes the fixed generated public directory under this repository.
"""
from pathlib import Path
import argparse
import hashlib
import json
import os
import shutil
import subprocess

repo = Path(__file__).resolve().parents[2]
public = repo / "rust/target/dx/omoide-web/release/web/public"
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--offline", action="store_true")
args = parser.parse_args()
assert not public.is_symlink()
assert public.resolve().is_relative_to((repo / "rust/target").resolve())
dx = os.environ.get("DX") or shutil.which("dx")
if not dx:
    raise SystemExit("Install the pinned Dioxus CLI or set DX to its executable.")
if not shutil.which("wasm-opt"):
    raise SystemExit("wasm-opt must be available on PATH for the release optimizer.")
if public.exists():
    shutil.rmtree(public)
command = [dx, "build", "--package", "omoide-web", "--platform", "web",
           "--release", "--profile", "web-release", "--debug-symbols", "false", "--locked"]
if args.offline:
    command.append("--offline")
subprocess.run(command, cwd=repo / "rust/crates/omoide-web", check=True)
wasm_files = list((public / "assets").glob("*.wasm"))
assert len(wasm_files) == 1, f"Expected one clean WASM artifact: {wasm_files}"
wasm = wasm_files[0]
compressed = wasm.with_suffix(".wasm.br")
assert compressed.is_file(), "Dioxus must precompress the release WASM"
metrics = {"profile": "web-release", "wasm": wasm.name,
           "wasm_bytes": wasm.stat().st_size, "brotli_bytes": compressed.stat().st_size,
           "brotli_limit_bytes": 3_000_000,
           "sha256": hashlib.sha256(wasm.read_bytes()).hexdigest()}
(public.parent / "size.json").write_text(json.dumps(metrics, indent=2)+"\n", encoding="utf-8")
print(json.dumps(metrics))
assert metrics["brotli_bytes"] <= metrics["brotli_limit_bytes"], "WASM exceeds P5-12 size gate"
