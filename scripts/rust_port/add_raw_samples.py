"""Add user-provided RAW samples to the parity fixtures (PLAN.md R14).

Copies the given files into `fixtures/media/raw/` (gitignored; the originals
are only read) and lists every file there in `manifest.json` as an `image`
item with id `raw_<name>`. `dump_parity_fixtures.py --sections media` keeps
them when it rebuilds the manifest. Rerun the per-module generators
afterwards (frames/phash/blur sections, thumbnails, exif).

    .venv/Scripts/python -I scripts/rust_port/add_raw_samples.py <file> [<file> ...]
"""
from __future__ import annotations

import hashlib
import json
import shutil
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
FIXTURES = REPO_ROOT / "docs" / "rust-port" / "fixtures"
RAW_DIR = FIXTURES / "media" / "raw"


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with open(path, "rb") as stream:
        for chunk in iter(lambda: stream.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def raw_items() -> list[dict]:
    """Manifest items for every file in `media/raw/`."""
    if not RAW_DIR.is_dir():
        return []
    return [
        {"id": "raw_" + p.name.replace(".", "_").lower(), "kind": "image", "path": str(p),
         "source": "user-provided camera sample", "sha256": sha256(p)}
        for p in sorted(RAW_DIR.iterdir()) if p.is_file()
    ]


def main(sources: list[str]) -> None:
    RAW_DIR.mkdir(parents=True, exist_ok=True)
    for source in map(Path, sources):
        target = RAW_DIR / source.name
        if target.exists() and target.stat().st_size == source.stat().st_size and sha256(target) == sha256(source):
            print(f"unchanged {target.name}")
            continue
        shutil.copyfile(source, target)  # read-only on the original
        print(f"copied {target.name}")
    manifest_path = FIXTURES / "manifest.json"
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    items = [i for i in manifest["items"] if not i["id"].startswith("raw_")] + raw_items()
    manifest["items"] = items
    with open(manifest_path, "w", encoding="utf-8", newline="") as stream:
        json.dump(manifest, stream, indent=1, ensure_ascii=False)
    print(f"manifest: {len(items)} items ({len(raw_items())} raw samples)")


if __name__ == "__main__":
    main(sys.argv[1:])
