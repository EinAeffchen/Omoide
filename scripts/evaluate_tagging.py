"""Reproducible tagging ablations on COCO128; all artifacts stay in the lab.

python scripts/tagging_lab_setup.py --download --ram-model int8
python scripts/evaluate_tagging.py --clip-model-dir PATH --ram-model PATH
The held-out half is never used to fit cutoffs. This is a pilot, not a claim
about accuracy on the user's collection. COCO does not label man/woman.
"""
from __future__ import annotations

import argparse
import asyncio  # Load Windows subprocess transports before the app's windowless launcher.
import json
import os
from pathlib import Path
import sys
import time

import numpy as np
from PIL import Image, ImageOps

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
LAB = ROOT / ".data" / "tagging-lab"
os.environ["APPDATA"] = str(LAB / "appdata")
os.environ["XDG_CONFIG_HOME"] = str(LAB / "appdata")

CLASSES = {"person": 0, "bicycle": 1, "car": 2, "bus": 5,
           "bird": 14, "cat": 15, "dog": 16, "horse": 17,
           "bottle": 39, "banana": 46, "pizza": 53, "chair": 56,
           "potted plant": 58, "laptop": 63}


def metrics(predicted, expected):
    tp = int((predicted & expected).sum())
    fp = int((predicted & ~expected).sum())
    fn = int((~predicted & expected).sum())
    return {"precision": tp / max(1, tp + fp), "recall": tp / max(1, tp + fn),
            "f1": 2 * tp / max(1, 2 * tp + fp + fn), "tp": tp, "fp": fp, "fn": fn}


def run(args):
    from app.clip_onnx import ClipEncoder
    import app.tagging as tagging
    from app.tagging_features import make_tag_views
    files = sorted((LAB / "coco128" / "images" / "train2017").glob("*.jpg"))
    if args.limit:
        files = files[:args.limit]
    train_count = len(files)
    validation_labels = {}
    if args.validation:
        manifest = json.loads((LAB / "validation" / "labels.json").read_text())
        validation_labels = {item["file"]: item["labels"] for item in manifest["images"]}
        files.extend(LAB / "validation" / name for name in sorted(validation_labels))
    names = list(CLASSES)
    expected = np.zeros((len(files), len(names)), dtype=bool)
    for index, file in enumerate(files):
        if index >= train_count:
            expected[index] = [name in validation_labels[file.name] for name in names]
            continue
        label_file = LAB / "coco128" / "labels" / "train2017" / (file.stem + ".txt")
        labels = {int(line.split()[0]) for line in label_file.read_text().splitlines() if line.strip()} if label_file.exists() else set()
        expected[index] = [CLASSES[name] in labels for name in names]
    # Fixed random split; independent of features, labels and threshold tuning.
    if args.validation:
        train, test = np.arange(train_count), np.arange(train_count, len(files))
    else:
        permutation = np.random.default_rng(90427).permutation(len(files))
        train = permutation[:len(files) // 2]
        test = permutation[len(files) // 2:]
    encoder = ClipEncoder(args.clip_model_dir, prefer_gpu=not args.cpu)
    tagging.get_clip_encoder = lambda: encoder
    new_vectors = tagging.build_tag_vector_map(names)
    new_matrix = np.stack(list(new_vectors.values()))
    templates = ("{tag}", "a photo of {tag}", "a photo of a {tag}", "a picture of {tag}")
    old = encoder.encode_texts([template.format(tag=name) for name in names for template in templates])
    old_matrix = old.reshape(len(names), len(templates), -1).mean(axis=1)
    old_matrix /= np.maximum(np.linalg.norm(old_matrix, axis=1, keepdims=True), 1e-12)

    all_features = {}
    timings = {}
    for mode in ("center", "full", "multi"):
        prefix = "validation" if args.validation else "coco"
        cache = LAB / f"{prefix}-features-{mode}-v1.npz"
        warm = {}
        seed = LAB / f"coco-features-{mode}-v1.npz"
        if args.validation and seed.exists() and not args.recompute:
            saved = np.load(seed, allow_pickle=False)
            warm = {name: saved[f"image_{index}"] for index, name in enumerate(saved["files"].tolist())}
        if cache.exists() and not args.recompute:
            saved = np.load(cache, allow_pickle=False)
            if saved["files"].tolist() == [file.name for file in files]:
                all_features[mode] = [saved[f"image_{index}"] for index in range(len(files))]
                timings[mode] = float(saved["seconds"])
                print(f"Reused {mode} features", flush=True)
                continue
        features = []
        start = time.perf_counter()
        for index, file in enumerate(files):
            if file.name in warm:
                features.append(warm[file.name])
                continue
            with Image.open(file) as source:
                image = ImageOps.exif_transpose(source).convert("RGB")
                views = make_tag_views(image, mode)
                features.append(encoder.encode_images(views))
                for view in views:
                    view.close()
                image.close()
            if index % 8 == 0:
                print(f"{mode}: {index + 1}/{len(files)}", flush=True)
        timings[mode] = time.perf_counter() - start
        all_features[mode] = features
        np.savez_compressed(cache, files=[file.name for file in files], seconds=timings[mode],
                            **{f"image_{index}": feature for index, feature in enumerate(features)})
    scores = {}
    scores["legacy-prompts"] = np.array([tagging.aggregate_tag_scores(old_matrix, vectors)
                                           for vectors in all_features["center"]])
    for mode, features in all_features.items():
        scores[f"descriptions-{mode}"] = np.array([
            tagging.aggregate_tag_scores(new_matrix, vectors) for vectors in features])
    predictions = {}
    for ceiling in (0.45, 0.30):
        background = scores["legacy-prompts"][train]
        cutoffs = np.clip(background.mean(axis=0) + 2 * background.std(axis=0), 0.15, ceiling)
        predictions[f"legacy-ceiling-{ceiling}"] = scores["legacy-prompts"] > cutoffs
    fitted = {}
    for mode in ("center", "full", "multi"):
        values = scores[f"descriptions-{mode}"]
        predictions[f"descriptions-{mode}-fixed"] = values > 0.20
        base = tagging.fit_tag_threshold(values[train].ravel(), expected[train].ravel(),
            default=0.20, target_precision=args.target_precision)
        thresholds = [tagging.fit_tag_threshold(values[train, index], expected[train, index],
            default=base, target_precision=args.target_precision) for index in range(len(names))]
        fitted[mode] = dict(zip(names, thresholds))
        predictions[f"descriptions-{mode}-calibrated"] = values > thresholds

    ram_info = None
    if args.ram_model:
        from app.ram_onnx import RamTagger
        started = time.perf_counter()
        ram = RamTagger(args.ram_model, prefer_gpu=not args.cpu)
        ram_info = {"load_seconds": time.perf_counter() - started,
                    "providers": ram.session.get_providers(), "model": ram.signature,
                    "supported_tags": [name for name in names if name in ram.index]}
        ram_values = scores["descriptions-full"].copy()
        ram_cutoffs = np.full(len(names), 0.20)
        for index, name in enumerate(names):
            if name in ram.index:
                ram_cutoffs[index] = ram.thresholds[ram.index[name]]
        cache = LAB / f"{prefix}-ram-{args.ram_model.stem}-v1.npz"
        warm_ram = {}
        seed = LAB / f"coco-ram-{args.ram_model.stem}-v1.npz"
        if args.validation and seed.exists() and not args.recompute:
            saved = np.load(seed, allow_pickle=False)
            seed_files = sorted((LAB / "coco128" / "images" / "train2017").glob("*.jpg"))
            if len(saved["scores"]) == len(seed_files):
                warm_ram = dict(zip([file.name for file in seed_files], saved["scores"]))
        if cache.exists() and not args.recompute:
            saved = np.load(cache, allow_pickle=False)
            ram_values, ram_seconds = saved["scores"], float(saved["seconds"])
        else:
            start = time.perf_counter()
            for index, file in enumerate(files):
                if file.name in warm_ram:
                    ram_values[index] = warm_ram[file.name]
                    continue
                with Image.open(file) as image:
                    result = ram.predict(image, ram_info["supported_tags"])
                for tag_index, name in enumerate(names):
                    if name in result:
                        ram_values[index, tag_index] = result[name]
                if index % 8 == 0:
                    print(f"RAM++: {index + 1}/{len(files)}", flush=True)
            ram_seconds = time.perf_counter() - start
            np.savez_compressed(cache, scores=ram_values, seconds=ram_seconds, files=[file.name for file in files])
        ram_info["seconds"] = ram_seconds
        scores["ram-hybrid"] = ram_values
        predictions["ram-hybrid-default"] = ram_values > ram_cutoffs
        ram_fitted = [tagging.fit_tag_threshold(ram_values[train, index], expected[train, index],
            default=ram_cutoffs[index], target_precision=0.9) for index in range(len(names))]
        fitted["ram"] = dict(zip(names, ram_fitted))
        predictions["ram-hybrid-calibrated"] = ram_values > ram_fitted

    report = {"dataset": "COCO128 training / separate COCO2017 validation" if args.validation else "COCO128 pilot", "images": len(files), "train_images": len(train),
              "test_images": len(test), "tags": names,
              "clip_training_precision_target": args.target_precision,
              "clip_providers": encoder._visual.get_providers(), "clip_seconds": timings,
              "ram": ram_info, "thresholds": fitted,
              "holdout": {name: metrics(predicted[test], expected[test])
                          for name, predicted in predictions.items()},
              "per_tag": {name: {tag: metrics(predicted[test, index], expected[test, index])
                                 for index, tag in enumerate(names)}
                          for name, predicted in predictions.items()}}
    (LAB / f"{prefix}-evaluation-{args.ram_model.stem if args.ram_model else 'clip'}.json").write_text(json.dumps(report, indent=2), encoding="utf-8")
    (LAB / f"{prefix}-predictions.json").write_text(json.dumps({
        "files": [file.name for file in files], "tags": names,
        "train": train.tolist(), "test": test.tolist(), "labels": expected.tolist(),
        "scores": {name: values.tolist() for name, values in scores.items()},
    }, indent=2), encoding="utf-8")
    print(json.dumps({"holdout": report["holdout"], "timings": timings, "ram": ram_info}, indent=2), flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--clip-model-dir", type=Path, required=True)
    parser.add_argument("--ram-model", type=Path)
    parser.add_argument("--cpu", action="store_true")
    parser.add_argument("--limit", type=int)
    parser.add_argument("--recompute", action="store_true")
    parser.add_argument("--validation", action="store_true")
    parser.add_argument("--target-precision", type=float, default=0.8)
    run(parser.parse_args())
