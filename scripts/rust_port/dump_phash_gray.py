"""Export Pillow's `convert("L")` of every fixture image for the phash parity test.

`imagehash.phash` starts with `image.convert("L")`; saving that grayscale
image lets the Rust test check the hash math (LANCZOS 32x32, DCT, median)
separately from decoding and mode conversion. Writes
`fixtures/out/phash/gray/<id>.png` and `gray.json` (`{id: [mode, phash]}`).

Pure Pillow/imagehash (plus pillow-heif for HEIF, as `app.raw.open_image`
registers it); it does not import `app`. RAW files are skipped (none in the
fixture set).

    .venv/Scripts/python -I scripts/rust_port/dump_phash_gray.py
"""

import json
from pathlib import Path

import imagehash
from PIL import Image

try:
    from pillow_heif import register_heif_opener

    register_heif_opener()
except ImportError:  # pragma: no cover
    pass

ROOT = Path(__file__).resolve().parents[2] / "docs" / "rust-port" / "fixtures"
OUT = ROOT / "out" / "phash" / "gray"


def main() -> None:
    items = json.loads((ROOT / "manifest.json").read_text(encoding="utf-8"))["items"]
    OUT.mkdir(parents=True, exist_ok=True)
    res = {}
    for item in items:
        if item["kind"] != "image":
            continue
        with Image.open(item["path"]) as img:
            mode = img.mode
            gray = img.convert("L")
            res[item["id"]] = [mode, str(imagehash.phash(img))]
        gray.save(OUT / f"{item['id']}.png")
    (OUT / "gray.json").write_text(json.dumps(res, indent=1), encoding="utf-8")
    print(f"{len(res)} images -> {OUT}")


if __name__ == "__main__":
    main()
