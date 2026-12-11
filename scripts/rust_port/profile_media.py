"""Time Python image primitives on already-copied beta photos; no app imports."""
import argparse
from collections import defaultdict
import json
from pathlib import Path
import time

import cv2
import imagehash
import numpy as np
from PIL import Image, ImageOps

REPO = Path(__file__).resolve().parents[2]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--media", type=Path, required=True)
    args = parser.parse_args()
    root = args.media.resolve(strict=True)
    if not root.is_relative_to((REPO / "out").resolve()):
        parser.error("use only disposable media under workspace out/")
    times = defaultdict(float)
    paths = sorted(p for p in root.iterdir() if p.is_file())
    for path in paths:
        assert path.resolve().is_relative_to(root)
        start = time.perf_counter()
        with Image.open(path) as image:
            w, h = image.size
            orientation = image.getexif().get(274, 1)
            swaps = orientation in {5, 6, 7, 8}
            ow, oh = (h, w) if swaps else (w, h)
            scale = min(1, 1280 / max(ow, oh))
            tw, th = int(ow * scale), int(oh * scale)
            times["open"] += time.perf_counter() - start
            start = time.perf_counter()
            image.draft("RGB", (max((w+1)//2, th if swaps else tw), max((h+1)//2, tw if swaps else th)))
            image.load()
            times["decode"] += time.perf_counter() - start
            start = time.perf_counter()
            decoded = ImageOps.exif_transpose(image).convert("RGB")
            times["orient_rgb"] += time.perf_counter() - start
            start = time.perf_counter()
            gray = np.asarray(decoded.convert("L"))
            times["gray"] += time.perf_counter() - start
            start = time.perf_counter()
            rgb = np.asarray(decoded)
            if (rgb.shape[1], rgb.shape[0]) != (tw, th):
                rgb = cv2.resize(rgb, (tw, th), interpolation=cv2.INTER_AREA)
            times["area"] += time.perf_counter() - start
            assert gray.size and rgb.size
        start = time.perf_counter()
        with Image.open(path) as full:
            full.load()
            times["full_decode"] += time.perf_counter() - start
            start = time.perf_counter()
            imagehash.phash(full)
            times["phash"] += time.perf_counter() - start
            start = time.perf_counter()
            thumb = ImageOps.exif_transpose(full)
            thumb.thumbnail((360, -1))
            thumb.convert("RGB")
            times["thumbnail"] += time.perf_counter() - start
    print(json.dumps({"count":len(paths), "seconds":dict(times)}, indent=2))


if __name__ == "__main__":
    main()
