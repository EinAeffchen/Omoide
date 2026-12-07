"""Media thumbnails and the thumbnail folder rotation (P3-3 reference).

Writes `fixtures/out/thumbnails/`:
- `thumbnails.json`:
  - `settings`: `scan.auto_rotate`, `general.thumb_dir_folder_size`
  - `items`, per manifest item:
    - `mode`: the Pillow mode `Image.open` reports (images)
    - `scan`: `process_file`'s prepared thumbnail saved by
      `save_thumbnail_image` (size, relative path or error)
    - `generate`: `generate_thumbnail` (photos: re-decode, videos: ffmpeg)
    - `fixed`: `scan`/`generate` again with the port's fix applied to
      Python (PLAN.md §16.1 F90: no upscaling; Pillow's `thumbnail((360, -1))`
      is skipped for images at most 360 px wide, ffmpeg scales videos to
      `min(360, iw)`; F91: `I;16` resized without `reduce()`), only for the
      items it changes
  - `extras`: generated images (`extras/`) for modes and paths the
    manifest lacks (RGBA/LA/`1`/CMYK/`P` with `reduce()`, a JPEG comment,
    EXIF rotation, large `I;16`, a 3×1000 strip); they get `items` rows too
  - `rotation`: `get_thumb_folder` results for a scripted sequence (folder
    size 3, pre-existing numbered and non-numbered folders)
- `<id>_scan.jpg` / `<id>_gen.jpg` (`_fixed` variants): the bytes each
  path wrote

Runs on a throwaway profile (`_isolate.isolate`, no links to real data); the
thumbnails land in its `thumb_dir`. Reads only the fixture media.

    .venv/Scripts/python -I -W ignore scripts/rust_port/dump_thumbnail_fixtures.py
"""
from __future__ import annotations

import json
import shutil
import sys
import tempfile
from pathlib import Path
from types import SimpleNamespace

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _isolate import REPO_ROOT, assert_isolated, isolate  # noqa: E402

FIXTURES = REPO_ROOT / "docs" / "rust-port" / "fixtures"
OUT = FIXTURES / "out" / "thumbnails"


def row_without_mode(row: dict) -> dict:
    return {k: v for k, v in row.items() if k in ("scan", "generate")}


def make_extras(folder: Path) -> list[dict]:
    """Deterministic images for the modes and paths the manifest lacks."""
    import numpy as np
    from PIL import Image

    folder.mkdir(parents=True)
    rng = np.random.default_rng(7)

    def field(w: int, h: int, channels: int) -> np.ndarray:
        y, x = np.mgrid[0:h, 0:w]
        planes = [((x * (3 + c) + y * (5 + 2 * c)) // (4 + c) + (x * y) // (97 + c)) % 256 for c in range(channels)]
        noise = rng.integers(-12, 13, size=(h, w, channels))
        return np.clip(np.stack(planes, axis=-1) + noise, 0, 255).astype(np.uint8)

    made = []

    def add(name: str, im: Image.Image, fmt: str, **save) -> None:
        path = folder / f"{name}.{'jpg' if fmt == 'JPEG' else 'png'}"
        im.save(path, format=fmt, **save)
        made.append({"id": f"extra_{name}", "kind": "image", "path": str(path)})

    rgba = field(2000, 1500, 4)
    rgba[..., 3] = np.linspace(0, 255, 2000, dtype=np.uint8)[None, :]
    add("rgba_big", Image.fromarray(rgba), "PNG")
    la = field(1600, 1200, 2)
    add("la_big", Image.fromarray(la), "PNG")
    add("one_big", Image.fromarray(field(1500, 1000, 1)[..., 0] > 127).convert("1"), "PNG")
    add("cmyk_big", Image.frombytes("CMYK", (2000, 1400), field(2000, 1400, 4).tobytes()), "JPEG", quality=90)
    add("comment", Image.fromarray(field(1600, 1200, 3)), "JPEG", quality=90, comment=b"omoide thumbnail")
    oriented = Image.fromarray(field(1600, 1200, 3))
    exif = oriented.getexif()
    exif[0x0112] = 6
    add("orient6", oriented, "JPEG", quality=90, exif=exif.tobytes())
    gray16 = (field(2000, 1500, 1)[..., 0].astype(np.uint16) * 2)
    add("gray16_big", Image.fromarray(gray16), "PNG")
    add("tall_strip", Image.fromarray(field(3, 1000, 3)), "PNG")
    add("palette_big", Image.fromarray(field(2000, 1300, 3)).quantize(64), "PNG")
    return made


def main() -> None:
    root = isolate()
    # app.subprocess_helpers replaces subprocess.Popen with a function on
    # Windows (PLAN.md §16 F79); asyncio must be imported before that.
    import asyncio  # noqa: F401

    from PIL import Image

    from app import thumbnails
    from app.config import settings
    from app.media_files import process_file

    assert_isolated(root)
    thumb_dir = Path(settings.general.thumb_dir).resolve()
    if root not in thumb_dir.parents:
        raise RuntimeError(f"thumb_dir escaped isolation: {thumb_dir}")
    items = json.loads((FIXTURES / "manifest.json").read_text(encoding="utf-8"))["items"]
    if OUT.exists():
        shutil.rmtree(OUT)
    OUT.mkdir(parents=True)

    def keep(rel: str | None, name: str) -> dict:
        if not rel:
            return {}
        data = (thumb_dir / rel).read_bytes()
        (OUT / name).write_bytes(data)
        with Image.open(thumb_dir / rel) as im:
            size = list(im.size)
        return {"path": rel, "size": size}

    def run(n: int, item: dict, suffix: str) -> dict:
        path = Path(item["path"])
        row: dict = {}
        if item["kind"] == "image":
            media, thumb_img, error = process_file(path)
            scan = {"error": error}
            if media is not None and thumb_img is not None:
                media.id = n
                scan["thumb_mode"] = thumb_img.mode
                scan["thumb_size"] = list(thumb_img.size)
                rel, err = thumbnails.save_thumbnail_image(media, thumb_img)
                scan.update(keep(rel, f"{item['id']}_scan{suffix}.jpg"), error=err)
            row["scan"] = scan
        media = SimpleNamespace(id=n, path=str(path))
        rel, err = thumbnails.generate_thumbnail(media)
        row["generate"] = {"error": err, **keep(rel, f"{item['id']}_gen{suffix}.jpg")}
        return row

    # F90 fix, patched into Python: no upscaling.
    original_thumbnail = Image.Image.thumbnail
    original_run = thumbnails.run_silent

    def fixed_thumbnail(self, size, *args, **kwargs):
        if tuple(size) == (360, -1) and self.width <= 360:
            return None
        if self.mode == "I;16":
            kwargs["reducing_gap"] = None
        return original_thumbnail(self, size, *args, **kwargs)

    def fixed_run(cmd, *args, **kwargs):
        cmd = ["scale='min(360,iw)':-1" if c == "scale=360:-1" else c for c in cmd]
        return original_run(cmd, *args, **kwargs)

    extras = make_extras(OUT / "extras")
    res = {}
    for n, item in enumerate(items + extras, start=1):
        path = Path(item["path"])
        row: dict = {"kind": item["kind"]}
        if item["kind"] == "image":
            try:
                with Image.open(path) as im:
                    row["mode"] = im.mode
                    row["source_size"] = list(im.size)
            except Exception as exc:
                row["mode"] = f"error: {exc}"
        row.update(run(n, item, ""))
        small = row.get("source_size", [361])[0] <= 360
        if small or item["kind"] == "video" or row.get("mode") == "I;16":
            # Same media id → same file: remove the first pass's output, or
            # ffmpeg's "-ss 1 wrote nothing" case would find it (F92).
            for key in ("scan", "generate"):
                if rel := row.get(key, {}).get("path"):
                    (thumb_dir / rel).unlink(missing_ok=True)
            Image.Image.thumbnail = fixed_thumbnail
            thumbnails.run_silent = fixed_run
            try:
                fixed = run(n, item, "_fixed")
            finally:
                Image.Image.thumbnail = original_thumbnail
                thumbnails.run_silent = original_run
            if fixed != row_without_mode(row) or small:
                row["fixed"] = fixed
            else:
                for name in OUT.glob(f"{item['id']}_*_fixed.jpg"):
                    name.unlink()
        res[item["id"]] = row
        print(item["id"], row.get("mode"), row.get("scan", {}).get("thumb_size"), row["generate"].get("size"),
              "fixed" if "fixed" in row else "", row["generate"]["error"] or "")

    # Folder rotation: size 3, a fresh base, then a base with existing
    # numbered folders (sorted numerically: 2 < 10) holding files.
    folder_size = settings.general.thumb_dir_folder_size
    settings.general.thumb_dir_folder_size = 3
    rotation = {}
    with tempfile.TemporaryDirectory(dir=root) as tmp:
        fresh = Path(tmp) / "fresh"
        rotation["fresh"] = [thumbnails.get_thumb_folder(fresh).name for _ in range(8)]
        existing = Path(tmp) / "existing"
        for name, files in (("2", 3), ("10", 2)):
            (existing / name).mkdir(parents=True)
            for i in range(files):
                (existing / name / f"{i}.jpg").write_bytes(b"x")
        (existing / "10" / "sub").mkdir()
        rotation["existing"] = [thumbnails.get_thumb_folder(existing).name for _ in range(5)]
        bad = Path(tmp) / "non_numeric"
        (bad / "1").mkdir(parents=True)
        (bad / "tmp").mkdir()
        try:
            rotation["non_numeric"] = [thumbnails.get_thumb_folder(bad).name]
        except Exception as exc:
            rotation["non_numeric"] = f"{type(exc).__name__}: {exc}"

    out = {
        "settings": {
            "auto_rotate": settings.scan.auto_rotate,
            "thumb_dir_folder_size": folder_size,
        },
        "items": res,
        "extras": extras,
        "rotation": rotation,
    }
    (OUT / "thumbnails.json").write_text(json.dumps(out, indent=1), encoding="utf-8")
    print(f"{len(res)} items -> {OUT}")


if __name__ == "__main__":
    main()
