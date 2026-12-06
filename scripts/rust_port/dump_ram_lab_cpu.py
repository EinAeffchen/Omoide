"""RAM++ scores of the tagging lab on the CPU provider (P2-12 reference).

evaluate_tagging.py ran RAM++ on DirectML; the Rust port runs on CPU. This
scores the same images (COCO128 + the validation sample, in evaluation order)
with the Python RamTagger on CPU so the gate can tell provider noise from port
differences. Output: .data/tagging-lab/ram-cpu-fp16-scores.npy (rows ×
14 tags, NaN for tags RAM++ does not know). No user data is read.
"""
from __future__ import annotations

import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _isolate import REPO_ROOT, assert_isolated, isolate  # noqa: E402

LAB = REPO_ROOT / ".data" / "tagging-lab"
NAMES = ["person", "bicycle", "car", "bus", "bird", "cat", "dog", "horse",
         "bottle", "banana", "pizza", "chair", "potted plant", "laptop"]


def main() -> None:
    root = isolate()
    import numpy as np
    from PIL import Image

    from app.ram_onnx import RamTagger

    assert_isolated(root)
    files = sorted((LAB / "coco128" / "images" / "train2017").glob("*.jpg"))
    manifest = json.loads((LAB / "validation" / "labels.json").read_text())
    files += [LAB / "validation" / name for name in sorted(i["file"] for i in manifest["images"])]
    ram = RamTagger(LAB / "ram" / "onnx" / "vision_model_fp16.onnx", prefer_gpu=False)
    print(ram.session.get_providers(), flush=True)
    supported = [n for n in NAMES if n in ram.index]
    out = np.full((len(files), len(NAMES)), np.nan)
    for row, file in enumerate(files):
        with Image.open(file) as image:
            result = ram.predict(image, supported)
        for col, name in enumerate(NAMES):
            if name in result:
                out[row, col] = result[name]
        if row % 32 == 0:
            print(f"{row + 1}/{len(files)}", flush=True)
    np.save(LAB / "ram-cpu-fp16-scores.npy", out)


if __name__ == "__main__":
    main()
