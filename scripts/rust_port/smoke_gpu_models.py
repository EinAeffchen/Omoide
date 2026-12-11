"""Run existing CLIP/ArcFace/SCRFD/RAM++ GPU parity tests in the packaged runtime.

Requires the explicitly built --target gpu-validation image. Copies only the
required public model directories; never mounts or changes a real profile.
Runs twice in fresh containers to prove persisted TensorRT engine reuse.
"""
import argparse
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile

from smoke_docker import engine_snapshot


REQUIRED = (
    "clip/XLM-Roberta-Base-ViT-B-32__laion5b_s13b_b90k/visual/model.onnx",
    "models/buffalo_l/w600k_r50.onnx",
    "models/buffalo_l/det_10g.onnx",
    "ram/recognize-anything-plus-model-ONNX/onnx/vision_model_fp16.onnx",
    "ram/recognize-anything-plus-model-ONNX/ram_tag_list.txt",
    "ram/recognize-anything-plus-model-ONNX/ram_tag_list_threshold.txt",
    "ram/recognize-anything-plus-model-ONNX/tag_embeddings.npy",
)
DIRECTORIES = (
    "clip/XLM-Roberta-Base-ViT-B-32__laion5b_s13b_b90k/visual",
    "models/buffalo_l",
    "ram/recognize-anything-plus-model-ONNX",
)
MODELS = ("visual/model.onnx", "buffalo_l/w600k_r50.onnx", "buffalo_l/det_10g.onnx",
          "onnx/vision_model_fp16.onnx")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--image", default="omoide-rust:gpu-validation")
    parser.add_argument("--models", type=Path, required=True)
    parser.add_argument("--output-root", type=Path)
    args = parser.parse_args()
    source = args.models.resolve(strict=True)
    for name in REQUIRED:
        if not (source / name).is_file():
            parser.error(f"Missing required model asset: {source / name}")
    repo = Path(__file__).resolve().parents[2]
    output = (args.output_root or repo / "out/docker-smoke").resolve()
    output.mkdir(parents=True, exist_ok=True)
    root = Path(tempfile.mkdtemp(prefix="gpu-models-", dir=output))
    data = root / "data"
    models = data / ".omoide/models"
    models.mkdir(parents=True)
    print(f"Copying required models into {models}", flush=True)
    for name in DIRECTORIES:
        shutil.copytree(source / name, models / name, ignore=shutil.ignore_patterns("tensorrt"))
    env = dict(os.environ, MSYS_NO_PATHCONV="1")
    results = {"image": args.image, "root": str(root), "runs": {}}
    container = root.name

    def run(phase):
        print(f"Running {phase} packaged GPU model checks", flush=True)
        with (root / f"{phase}.log").open("w", encoding="utf-8") as log:
            subprocess.run([
                "docker", "run", "--rm", "--name", container, "--gpus", "all",
                "--mount", f"type=bind,source={data.as_posix()},target=/app/data",
                "-e", "OMOIDE_TEST_MODELS_DIR=/app/data/.omoide/models", "-e", "RUST_LOG=info",
                args.image,
            ], cwd=repo, env=env, stdout=log, stderr=subprocess.STDOUT,
               check=True, timeout=900)
        text = (root / f"{phase}.log").read_text(encoding="utf-8")
        assert "SKIP:" not in text, text[-3000:]
        assert "test result: ok. 5 passed" in text, text[-3000:]
        loaded = re.findall(r"Loaded ([^\r\n]+?) with providers \[([^\]]+)\]", text)
        for model in MODELS:
            assert any(name == model and "TensorrtExecutionProvider" in providers
                       and "CUDAExecutionProvider" in providers for name, providers in loaded), model
        snapshot = engine_snapshot(models)
        assert snapshot, "No persisted TensorRT engines"
        results["runs"][phase] = {
            "loaded_providers": loaded, "engines": snapshot,
            "cosines": re.findall(r"cosine\(cpu, gpu\) = ([0-9.]+)", text),
            "ram_max_score_difference": re.findall(r"max \|cpu - gpu\| score = ([0-9.e+-]+)", text),
        }
        print(f"PASS {phase}: all 5 tests, all 4 models on TensorRT/CUDA, {len(snapshot)} engines", flush=True)
        return snapshot

    try:
        cold = run("cold")
        warm = run("warm")
        assert cold == warm, "Engine files were replaced or changed on the warm container run"
        results["engines_reused"] = True
        print("PASS TensorRT engines reused across fresh containers", flush=True)
    except BaseException as error:
        results["error"] = repr(error)
        raise
    finally:
        subprocess.run(["docker", "rm", "-f", container], cwd=repo, env=env,
                       capture_output=True, timeout=30, check=False)
        (root / "report.json").write_text(json.dumps(results, indent=2) + "\n", encoding="utf-8")
        print(f"Report: {root / 'report.json'}", flush=True)


if __name__ == "__main__":
    main()
