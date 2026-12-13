"""L1: validate opt-in TensorRT FP16 against TensorRT FP32 and CPU (PLAN.md §16 F74, F76).

Requires the explicitly built --target gpu-validation image and an NVIDIA GPU.
Copies only the required models (never their old engines) into a fresh
folder, then runs in fresh containers:

1. `check-tensorrt-fp16` per mode on real images: cpu, fp32 (cold, warm),
   fp16 (cold, warm), and fp16 with TensorRT's library masked (provider
   fallback). Reports CLIP and ArcFace cosine, detector agreement, cold/warm
   load, per-image time and GPU memory, and checks that the FP32 and FP16
   engines are kept apart and reused unchanged.
2. `check-tagging-eval` (labeled tagging gate) on cpu, fp32 and fp16, with a
   copy of the tagging lab.

Gates: CLIP cosine >= 0.999 (C3) and ArcFace cosine >= 0.995 (C4) against
CPU for every image/face, and the tagging F1 gate. The report is written
even when a gate fails; the exit status is non-zero then.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile

import numpy as np



CLIP_DIR = "clip/XLM-Roberta-Base-ViT-B-32__laion5b_s13b_b90k"
DIRECTORIES = (CLIP_DIR, "models/buffalo_l")
NVINFER = "/usr/lib/x86_64-linux-gnu/libnvinfer.so.10"
IGNORE = shutil.ignore_patterns("tensorrt")


def engine_snapshot(models):
    """Size, mtime and hash of every persisted TensorRT engine (as smoke_docker.py)."""
    snapshot = {}
    for path in sorted(models.rglob("*.engine")):
        with path.open("rb") as stream:
            snapshot[path.relative_to(models).as_posix()] = {
                "bytes": path.stat().st_size, "mtime_ns": path.stat().st_mtime_ns,
                "sha256": hashlib.file_digest(stream, "sha256").hexdigest(),
            }
    return snapshot


def docker(env, cwd, log, args, timeout):
    with log.open("w", encoding="utf-8") as stream:
        result = subprocess.run(["docker", "run", "--rm", "--gpus", "all", *args], cwd=cwd, env=env,
                                stdout=stream, stderr=subprocess.STDOUT, timeout=timeout, check=False)
    return result.returncode, log.read_text(encoding="utf-8", errors="replace")


def loaded(text):
    return re.findall(r"Loaded ([^\r\n]+?) with providers \[([^\]]+)\]", text)


def cosine_stats(values):
    values = np.asarray(values, dtype=np.float64)
    if values.size == 0:
        return None
    return {"n": int(values.size), "min": float(values.min()), "p1": float(np.percentile(values, 1)),
            "mean": float(values.mean())}


def iou(a, b):
    x1, y1 = max(a[0], b[0]), max(a[1], b[1])
    x2, y2 = min(a[2], b[2]), min(a[3], b[3])
    inter = max(0.0, x2 - x1) * max(0.0, y2 - y1)
    union = (a[2] - a[0]) * (a[3] - a[1]) + (b[2] - b[0]) * (b[3] - b[1]) - inter
    return inter / union if union > 0 else 0.0


def compare(ref, other):
    """CLIP and face agreement of dump `other` against dump `ref`."""
    clip, arc, score_diff, box_iou = [], [], [], []
    unmatched_ref = unmatched_other = 0
    unmatched_scores = []
    for a, b in zip(ref["items"], other["items"], strict=True):
        assert a["file"] == b["file"]
        clip.append(float(np.dot(a["clip"], b["clip"])))
        free = list(range(len(b["faces"])))
        for face in a["faces"]:
            best = max(free, key=lambda j: iou(face["bbox"], b["faces"][j]["bbox"]), default=None)
            if best is None or iou(face["bbox"], b["faces"][best]["bbox"]) < 0.5:
                unmatched_ref += 1
                unmatched_scores.append(face["score"])
                continue
            free.remove(best)
            match = b["faces"][best]
            box_iou.append(iou(face["bbox"], match["bbox"]))
            score_diff.append(abs(face["score"] - match["score"]))
            if face["embedding"] and match["embedding"]:
                arc.append(float(np.dot(face["embedding"], match["embedding"])))
        unmatched_other += len(free)
        unmatched_scores.extend(b["faces"][j]["score"] for j in free)
    return {
        "clip_cosine": cosine_stats(clip),
        "arcface_cosine": cosine_stats(arc),
        "faces": {"ref": ref["faces"], "other": other["faces"], "matched": len(box_iou),
                  "only_ref": unmatched_ref, "only_other": unmatched_other,
                  "unmatched_scores": sorted(round(s, 4) for s in unmatched_scores),
                  "box_iou_min": min(box_iou, default=None),
                  "score_diff_max": max(score_diff, default=None),
                  "score_diff_mean": float(np.mean(score_diff)) if score_diff else None},
    }


def summary(dump, text):
    clip = [p for name, p in loaded(text) if name == "visual/model.onnx"]
    memory = dump["gpu_memory_mib"]
    used = None
    if memory["baseline"] is not None and memory["after_faces"] is not None:
        used = memory["after_faces"] - memory["baseline"]
    return {"providers": {"clip": clip[-1] if clip else None, **dump["providers"]},
            "clip_load_s": round(dump["clip_load_s"], 2), "clip_ms_per_image": round(dump["clip_ms_per_image"], 2),
            "face_load_s": round(dump["face_load_s"], 2), "face_ms_per_image": round(dump["face_ms_per_image"], 2),
            "gpu_memory_mib": memory, "gpu_memory_used_mib": used,
            "images": dump["images"], "faces": dump["faces"]}


def tagging_rows(text):
    rows = re.findall(r"^(\S+)\s+Rust F1 ([0-9.]+) \((\d+)/(\d+)/(\d+)\)\s+Python F1 ([0-9.]+).*?(ok|WORSE)$",
                      text, re.MULTILINE)
    sections = re.findall(r"^--- (.+?) \(", text, re.MULTILINE)
    per = len(rows) // max(len(sections), 1)
    out = {}
    for i, row in enumerate(rows):
        section = sections[i // per] if sections and per else "all"
        out.setdefault(section, {})[row[0]] = {"f1": float(row[1]), "tp_fp_fn": [int(row[2]), int(row[3]), int(row[4])],
                                               "python_f1": float(row[5]), "verdict": row[6]}
    return out


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--image", default="omoide-rust:gpu-validation")
    parser.add_argument("--models", type=Path, required=True, help="models folder with the default CLIP and buffalo_l")
    parser.add_argument("--images", type=Path, required=True, help="folder of real .jpg/.png images")
    parser.add_argument("--lab", type=Path, help="tagging lab (.data/tagging-lab); skipped without")
    parser.add_argument("--output-root", type=Path)
    args = parser.parse_args()
    source = args.models.resolve(strict=True)
    images = args.images.resolve(strict=True)
    repo = Path(__file__).resolve().parents[2]
    output = (args.output_root or repo / "out/l1-tensorrt").resolve()
    output.mkdir(parents=True, exist_ok=True)
    root = Path(tempfile.mkdtemp(prefix="l1-", dir=output))
    models = root / "models"
    for name in DIRECTORIES:
        shutil.copytree(source / name, models / name, ignore=IGNORE)
    dumps = root / "dumps"
    dumps.mkdir()
    env = dict(os.environ, MSYS_NO_PATHCONV="1")
    mounts = ["--mount", f"type=bind,source={models.as_posix()},target=/models",
              "--mount", f"type=bind,source={images.as_posix()},target=/images,readonly",
              "--mount", f"type=bind,source={dumps.as_posix()},target=/dumps"]
    report = {"image": args.image, "root": str(root), "runs": {}, "engines": {}, "gates": {}}
    failures = []

    def l1(run, mode, extra=()):
        print(f"L1 run {run}", flush=True)
        code, text = docker(env, repo, root / f"{run}.log", [
            *mounts, *extra, "--entrypoint", "/app/check-tensorrt-fp16",
            "-e", f"OMOIDE_L1_MODE={mode}", "-e", f"OMOIDE_TENSORRT_FP16={'1' if mode == 'fp16' else '0'}",
            "-e", "OMOIDE_TEST_MODELS_DIR=/models", "-e", "OMOIDE_L1_IMAGES=/images",
            "-e", f"OMOIDE_L1_OUT=/dumps/{run}.json", "-e", "RUST_LOG=info",
            args.image, "--ignored", "--nocapture", "--test-threads=1"], timeout=3600)
        if code != 0 or "test result: ok. 1 passed" not in text:
            raise RuntimeError(f"{run} failed ({code}):\n{text[-3000:]}")
        dump = json.loads((dumps / f"{run}.json").read_text(encoding="utf-8"))
        report["runs"][run] = summary(dump, text)
        print(f"  {json.dumps(report['runs'][run])}", flush=True)
        return dump, text

    try:
        cpu, _ = l1("cpu", "cpu")
        fp32, _ = l1("fp32-cold", "fp32")
        engines32 = engine_snapshot(models)
        l1("fp32-warm", "fp32")
        assert engine_snapshot(models) == engines32, "FP32 engines changed on the warm run"
        fp16, _ = l1("fp16-cold", "fp16")
        engines = engine_snapshot(models)
        assert {k: v for k, v in engines.items() if "/fp16/" not in k} == engines32, "FP16 run touched FP32 engines"
        engines16 = {k: v for k, v in engines.items() if "/fp16/" in k}
        assert engines16, "No FP16 engines"
        l1("fp16-warm", "fp16")
        assert engine_snapshot(models) == engines, "Engines changed on the FP16 warm run"
        report["engines"] = {"fp32": sorted(engines32), "fp16": sorted(engines16), "reused": True}
        for run in ("fp32-cold", "fp32-warm", "fp16-cold", "fp16-warm"):
            for model, providers in (("clip", report["runs"][run]["providers"]["clip"]),
                                     ("detector", ", ".join(report["runs"][run]["providers"]["detector"])),
                                     ("recognizer", ", ".join(report["runs"][run]["providers"]["recognizer"]))):
                if not providers or "TensorrtExecutionProvider" not in providers:
                    failures.append(f"{run}: {model} not on TensorRT ({providers})")
        # An empty file in place of TensorRT's library: sessions must fall back to CUDA.
        empty = root / "empty"
        empty.write_bytes(b"")
        fallback, _ = l1("fp16-no-tensorrt", "fp16",
                         ["--mount", f"type=bind,source={empty.as_posix()},target={NVINFER},readonly"])
        for model, providers in report["runs"]["fp16-no-tensorrt"]["providers"].items():
            providers = providers if isinstance(providers, str) else ", ".join(providers)
            if not providers or "TensorrtExecutionProvider" in providers or "CUDAExecutionProvider" not in providers:
                failures.append(f"fallback: {model} providers {providers}")
        report["comparisons"] = {
            "fp32_vs_cpu": compare(cpu, fp32),
            "fp16_vs_cpu": compare(cpu, fp16),
            "fp16_vs_fp32": compare(fp32, fp16),
            "fallback_vs_cpu": compare(cpu, fallback),
        }
        for name in ("fp32_vs_cpu", "fp16_vs_cpu", "fallback_vs_cpu"):
            c = report["comparisons"][name]
            report["gates"][f"{name} CLIP >= 0.999"] = c["clip_cosine"]["min"] >= 0.999
            if c["arcface_cosine"]:
                report["gates"][f"{name} ArcFace >= 0.995"] = c["arcface_cosine"]["min"] >= 0.995

        if args.lab:
            lab = root / "tagging-lab"
            print(f"Copying tagging lab to {lab}", flush=True)
            shutil.copytree(args.lab.resolve(strict=True), lab, ignore=IGNORE)
            report["tagging"] = {}
            for mode in ("cpu", "fp32", "fp16"):
                print(f"Tagging eval {mode}", flush=True)
                code, text = docker(env, repo, root / f"tagging-{mode}.log", [
                    "--mount", f"type=bind,source={models.as_posix()},target=/models",
                    "--mount", f"type=bind,source={lab.as_posix()},target=/lab",
                    "--entrypoint", "/app/check-tagging-eval",
                    "-e", "OMOIDE_TEST_MODELS_DIR=/models", "-e", "OMOIDE_TAGGING_LAB=/lab",
                    "-e", f"OMOIDE_EVAL_PREFER_GPU={'0' if mode == 'cpu' else '1'}",
                    "-e", f"OMOIDE_TENSORRT_FP16={'1' if mode == 'fp16' else '0'}", "-e", "RUST_LOG=info",
                    args.image, "--ignored", "--nocapture", "--test-threads=1"], timeout=7200)
                ram = re.findall(r"score ram-hybrid: max \|Rust - Python CPU\| ([0-9.e+-]+)", text)
                report["tagging"][mode] = {"passed": code == 0 and "test result: ok. 1 passed" in text,
                                           "ram_max_vs_python_cpu": ram[0] if ram else None,
                                           "providers": sorted({p for _, p in loaded(text)}),
                                           "holdout": tagging_rows(text)}
                report["gates"][f"tagging {mode} F1 gate"] = report["tagging"][mode]["passed"]
                print(f"  tagging {mode}: {'PASS' if report['tagging'][mode]['passed'] else 'FAIL'}", flush=True)
        failures += [name for name, ok in report["gates"].items() if not ok]
        report["failures"] = failures
    except BaseException as error:
        report["error"] = repr(error)
        raise
    finally:
        (root / "report.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
        print(f"Report: {root / 'report.json'}", flush=True)
    if failures:
        raise SystemExit("FAIL: " + "; ".join(failures))
    print("PASS: all L1 gates", flush=True)


if __name__ == "__main__":
    main()
