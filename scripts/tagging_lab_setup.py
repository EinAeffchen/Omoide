"""Prepare an isolated tagging experiment without changing the active profile."""
from __future__ import annotations

import argparse
import json
from pathlib import Path
import shutil
import sqlite3
from urllib.request import urlopen
import zipfile
from concurrent.futures import ThreadPoolExecutor

ROOT = Path(__file__).resolve().parents[1]
LAB = ROOT / ".data" / "tagging-lab"


def download(url: str, target: Path) -> None:
    if target.exists():
        return
    target.parent.mkdir(parents=True, exist_ok=True)
    temporary = target.with_suffix(target.suffix + ".part")
    print(f"Downloading {target.name}", flush=True)
    with urlopen(url, timeout=60) as response, temporary.open("wb") as output:
        shutil.copyfileobj(response, output, 1024 * 1024)
    temporary.replace(target)


def prepare_profile(source: Path) -> None:
    import yaml
    LAB.mkdir(parents=True, exist_ok=True)
    config = yaml.safe_load((source / "config.yaml").read_text())
    config["general"]["media_dirs"] = []
    config["general"]["write_xmp_sidecars"] = False
    config["scan"]["auto_scan"] = False
    profile = LAB / "profile"
    profile.mkdir(exist_ok=True)
    (profile / "config.yaml").write_text(yaml.safe_dump(config), encoding="utf-8")
    bootstrap = LAB / "appdata" / "omoide"
    bootstrap.mkdir(parents=True, exist_ok=True)
    (bootstrap / "bootstrap.yaml").write_text(yaml.safe_dump({
        "active_profile": str(profile),
        "profiles": [{"name": "Tagging Lab", "path": str(profile)}],
    }), encoding="utf-8")
    # Read-only sample references. No writes or migrations against the source.
    connection = sqlite3.connect((source / "database" / "omoide.db").as_uri() + "?mode=ro", uri=True)
    connection.row_factory = sqlite3.Row
    photos = connection.execute("""
        SELECT id,path,thumbnail_path,width,height FROM media
        WHERE duration IS NULL AND missing_since IS NULL
          AND width >= 300 AND height >= 300
        ORDER BY ((id * 2654435761) % 4294967296) LIMIT 80
    """).fetchall()
    videos = connection.execute("""
        SELECT id,path,thumbnail_path,duration FROM media
        WHERE duration IS NOT NULL AND missing_since IS NULL
        ORDER BY ((id * 2654435761) % 4294967296) LIMIT 8
    """).fetchall()
    sample = {"source_profile": str(source), "photos": [dict(row) for row in photos],
              "videos": [dict(row) for row in videos]}
    (LAB / "library-sample.json").write_text(json.dumps(sample, indent=2), encoding="utf-8")
    connection.close()
    print(f"Isolated profile: {profile}; sample: {len(photos)} photos, {len(videos)} videos")


def network_assets(ram_model: str | None = None) -> None:
    repo = "AX1Y2JP/recognize-anything-plus-model-ONNX"
    with urlopen(f"https://huggingface.co/api/models/{repo}/tree/main?recursive=true", timeout=30) as response:
        files = json.load(response)
    print(json.dumps([{key: item.get(key) for key in ("path", "size")} for item in files], indent=2), flush=True)
    download(f"https://huggingface.co/{repo}/resolve/main/README.md", LAB / "ram-readme.md")
    if ram_model:
        suffix = {"fp32": "", "fp16": "_fp16", "int8": "_int8"}[ram_model]
        for filename in (f"onnx/vision_model{suffix}.onnx", "tag_embeddings.npy",
                         "ram_tag_list.txt", "ram_tag_list_threshold.txt", "LICENSE"):
            download(f"https://huggingface.co/{repo}/resolve/main/{filename}", LAB / "ram" / filename)
    # COCO128 retains the independent COCO object annotations (80 categories).
    archive = LAB / "coco128.zip"
    download("https://github.com/ultralytics/assets/releases/download/v0.0.0/coco128.zip", archive)
    if not (LAB / "coco128").exists():
        with zipfile.ZipFile(archive) as zipped:
            for item in zipped.infolist():
                target = (LAB / item.filename).resolve()
                if not target.is_relative_to(LAB.resolve()):
                    raise ValueError("Dataset archive contains an invalid path")
            zipped.extractall(LAB)


def validation_assets() -> None:
    """An independent COCO validation sample, disjoint from COCO128 training images."""
    import random
    annotation_file = LAB / "instances_val2017.json"
    download("https://huggingface.co/datasets/merve/coco/resolve/main/annotations/instances_val2017.json", annotation_file)
    annotations = json.loads(annotation_file.read_text(encoding="utf-8"))
    category_names = {category["name"]: category["id"] for category in annotations["categories"]}
    priority = ("person", "bicycle", "car", "bus", "bird", "cat", "dog", "horse",
                "bottle", "banana", "pizza", "chair", "potted plant", "laptop")
    by_image: dict[int, set[int]] = {}
    for annotation in annotations["annotations"]:
        if not annotation.get("iscrowd", False):
            by_image.setdefault(annotation["image_id"], set()).add(annotation["category_id"])
    selected: set[int] = set()
    rng = random.Random(90427)
    for name in priority:
        candidates = sorted(image_id for image_id, categories in by_image.items()
                            if category_names[name] in categories)
        rng.shuffle(candidates)
        selected.update(candidates[:10])
    images = [image for image in annotations["images"] if image["id"] in selected]
    directory = LAB / "validation"
    directory.mkdir(exist_ok=True)
    def fetch(image):
        url = f"https://huggingface.co/datasets/merve/coco/resolve/main/val2017/{image['file_name']}"
        download(url, directory / image["file_name"])
    with ThreadPoolExecutor(max_workers=6) as pool:
        list(pool.map(fetch, images))
    manifest = {"dataset": "COCO2017 validation, class-enriched sample",
        "images": [{"file": image["file_name"], "labels": [name for name in priority
                      if category_names[name] in by_image.get(image["id"], set())]}
                   for image in images]}
    (directory / "labels.json").write_text(json.dumps(manifest, indent=2), encoding="utf-8")
    print(f"Independent validation sample: {len(images)} images", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--source-profile", type=Path)
    parser.add_argument("--download", action="store_true")
    parser.add_argument("--ram-model", choices=("fp32", "fp16", "int8"))
    parser.add_argument("--validation", action="store_true")
    arguments = parser.parse_args()
    if arguments.source_profile:
        prepare_profile(arguments.source_profile)
    if arguments.download:
        network_assets(arguments.ram_model)
    if arguments.validation:
        validation_assets()
