"""RAW previews (P3-5 follow-up to R14/F81).

Writes `fixtures/out/raw/raw.json`, per RAW manifest item (`add_raw_samples.py`):
- `thumb`: rawpy `extract_thumb()` (`format`, Pillow `size`, EXIF
  `orientation`)
- `embedded`: where LibRaw's JPEG comes from in the file. LibRaw splices its
  own `Exif` APP1 after the SOI when the embedded JPEG has none; `offset` /
  `length` / `sha256` describe the original embedded JPEG (SOI included),
  or `null` when the bytes are not found in the file

Reads only fixture media.

    .venv/Scripts/python -I -W ignore scripts/rust_port/dump_raw_fixtures.py
"""
from __future__ import annotations

import hashlib
import io
import json
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
FIXTURES = REPO_ROOT / "docs" / "rust-port" / "fixtures"
OUT = FIXTURES / "out" / "raw"
RAW_SUFFIXES = {".arw", ".cr2", ".cr3", ".nef", ".nrw", ".raf", ".dng", ".rw2", ".orf", ".pef", ".srw", ".raw"}


def main() -> None:
    import rawpy
    from PIL import Image

    items = json.loads((FIXTURES / "manifest.json").read_text(encoding="utf-8"))["items"]
    result = {}
    for item in items:
        path = Path(item["path"])
        if path.suffix.lower() not in RAW_SUFFIXES:
            continue
        data = path.read_bytes()
        with rawpy.imread(str(path)) as raw:
            thumb = raw.extract_thumb()
        row = {"path": str(path), "thumb": {"format": str(thumb.format)}, "embedded": None}
        if isinstance(thumb.data, bytes):
            jpeg = thumb.data
            image = Image.open(io.BytesIO(jpeg))
            row["thumb"].update(size=list(image.size), orientation=image.getexif().get(274, 1))
            payload = jpeg[2:]
            if jpeg[2:4] == b"\xff\xe1" and jpeg[6:12] == b"Exif\x00\x00":
                spliced = jpeg[4 + int.from_bytes(jpeg[4:6], "big"):]
                if data.find(b"\xff\xd8" + spliced) >= 0:
                    payload = spliced
            offset = data.find(b"\xff\xd8" + payload)
            if offset >= 0:
                original = data[offset:offset + 2 + len(payload)]
                row["embedded"] = {"offset": offset, "length": len(original),
                                   "sha256": hashlib.sha256(original).hexdigest()}
        else:
            row["thumb"]["shape"] = list(thumb.data.shape)
        result[item["id"]] = row
        print(item["id"], row["thumb"], row["embedded"] and row["embedded"]["offset"])
    OUT.mkdir(parents=True, exist_ok=True)
    with open(OUT / "raw.json", "w", encoding="utf-8", newline="") as stream:
        json.dump(result, stream, indent=1)
    print(f"{len(result)} RAW items -> {OUT}")


if __name__ == "__main__":
    main()
