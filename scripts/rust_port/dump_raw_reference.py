"""LibRaw/Pillow reference for RAW files outside the fixture set (VERIFY-2).

For every RAW file under the given folders, records what Python Omoide got
from `app/raw.py` (rawpy `extract_thumb`, opened with Pillow): the preview's
SHA-256 and size, the preview's EXIF orientation, and Pillow's Make, Model
and taken date (`DateTimeOriginal`, else `DateTime`). The Rust test
`omoide-media/tests/raw_reference.rs` compares against this JSON. Files are
only read.

    python -I scripts/rust_port/dump_raw_reference.py <out.json> <folder> [<folder> ...]
"""
from __future__ import annotations

import hashlib
import io
import json
import sys
from pathlib import Path

import rawpy
from PIL import ExifTags, Image

RAW = {".arw", ".cr2", ".cr3", ".dng", ".nef", ".nrw", ".orf", ".pef", ".raf", ".rw2", ".srw"}


def reference(path: Path) -> dict:
    entry: dict = {"file": str(path.resolve())}
    try:
        with rawpy.imread(str(path)) as raw:
            thumb = raw.extract_thumb()
            entry["libraw_flip"] = raw.sizes.flip
    except Exception as error:  # Python's scan failed on these too
        entry["error"] = str(error)
        return entry
    if thumb.format != rawpy.ThumbFormat.JPEG:
        entry["bitmap"] = list(thumb.data.shape)
        return entry
    image = Image.open(io.BytesIO(thumb.data))
    exif = image.getexif()
    taken = exif.get_ifd(ExifTags.IFD.Exif).get(ExifTags.Base.DateTimeOriginal) or exif.get(
        ExifTags.Base.DateTime)
    entry.update(
        sha256=hashlib.sha256(thumb.data).hexdigest(),
        size=list(image.size),
        orientation=exif.get(ExifTags.Base.Orientation, 1),
        make=(str(exif.get(ExifTags.Base.Make)).strip() if exif.get(ExifTags.Base.Make) else None),
        model=(str(exif.get(ExifTags.Base.Model)).strip() if exif.get(ExifTags.Base.Model) else None),
        taken=str(taken) if taken else None,
    )
    return entry


def main(out: str, folders: list[str]) -> None:
    files = sorted(p for folder in folders for p in Path(folder).rglob("*")
                   if p.is_file() and p.suffix.lower() in RAW)
    entries = [reference(p) for p in files]
    with open(out, "w", encoding="utf-8", newline="\n") as stream:
        json.dump(entries, stream, indent=1)
    print(f"{len(entries)} RAW files, {sum('sha256' in e for e in entries)} JPEG previews")


if __name__ == "__main__":
    sys.exit(main(sys.argv[1], sys.argv[2:]))
