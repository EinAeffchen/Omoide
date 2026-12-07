"""Geotag writes into files (P3-5b reference).

Writes `fixtures/out/geotag/`:
- `inputs/`: copies of the source files (fixture media and generated
  PNG/WebP/GIF/TIFF/BMP/HEIC variants); the Rust test works on its own copies
- `python/<case>.<ext>`: the file after Python's `update_exif_gps`
- `geotag.json`:
  - `cases`: per input and coordinate pair the target (`file` or `sidecar`),
    Python's GPS read back (Pillow, raw rationals and refs), the tags of the
    original that Python's write lost (piexif), for sidecar formats the
    sidecar bytes of the `fixed` reference (Python's RAW branch applied to
    every format the port sends to the sidecar, PLAN §16.1 F103) and whether
    Python's unpatched write changed the original
  - `block_reasons`: `_write_block_reason` for writable, read-only, missing
    and refused paths (case folder as `{dir}`)

Runs on a throwaway profile through `_isolate`; reads only fixture media and
writes only into `out/geotag/` and temp folders.

    .venv/Scripts/python -I -W ignore scripts/rust_port/dump_geotag_fixtures.py
"""
from __future__ import annotations

import json
import os
import shutil
import stat
import sys
import tempfile
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _isolate import REPO_ROOT, assert_isolated, isolate  # noqa: E402

FIXTURES = REPO_ROOT / "docs" / "rust-port" / "fixtures"
OUT = FIXTURES / "out" / "geotag"
MANIFEST_IDS = ["real_835", "real_568", "raw_gr000138_jpg", "syn_orientation_6", "syn_gps_tokyo", "syn_tiny",
                "raw_dsc01061_arw"]
COORDS = [(52.52, 13.405), (-33.8688, 151.2093), (10.999999999, -0.0000001)]


def make_inputs(folder: Path) -> list[Path]:
    import piexif
    import pillow_heif
    from PIL import Image, PngImagePlugin

    pillow_heif.register_heif_opener()
    items = {i["id"]: i for i in json.loads((FIXTURES / "manifest.json").read_text(encoding="utf-8"))["items"]}
    paths = []
    for mid in MANIFEST_IDS:
        source = Path(items[mid]["path"])
        target = folder / f"{mid}{source.suffix.lower()}"
        shutil.copyfile(source, target)
        paths.append(target)
    base = Image.new("RGB", (64, 48), (200, 100, 50))
    exif = piexif.dump({"0th": {piexif.ImageIFD.Make: b"Gen", piexif.ImageIFD.Orientation: 6},
                        "Exif": {piexif.ExifIFD.DateTimeOriginal: b"2020:01:02 03:04:05"}})
    info = PngImagePlugin.PngInfo()
    info.add_text("Comment", "keep me")
    made = {
        "plain.png": lambda p: base.save(p, pnginfo=info),
        "exif.png": lambda p: base.save(p, exif=exif),
        "lossy.webp": lambda p: base.save(p, quality=80),
        "lossless_exif.webp": lambda p: base.convert("RGBA").save(p, lossless=True, exif=exif),
        "anim.gif": lambda p: base.save(p, save_all=True, append_images=[base.rotate(90)], duration=100),
        "multi.tif": lambda p: base.save(p, save_all=True, append_images=[base.rotate(90)]),
        "b.bmp": lambda p: base.save(p),
        "p.heic": lambda p: base.save(p, quality=90),
    }
    for name, save in made.items():
        save(folder / name)
        paths.append(folder / name)
    return paths


def gps_of(path: Path):
    from PIL import Image
    with Image.open(path) as img:
        gps = img.getexif().get_ifd(0x8825)
    def rationals(v):
        return [[int(x.numerator), int(x.denominator)] for x in v] if v else None
    return {"lat_ref": gps.get(1), "lat": rationals(gps.get(2)), "lon_ref": gps.get(3), "lon": rationals(gps.get(4))}


def tags_of(path: Path) -> dict:
    """{"ifd:tag": repr(value)} as Pillow reads them (0th, Exif, GPS)."""
    from PIL import Image
    try:
        with Image.open(path) as img:
            exif = img.getexif()
    except Exception:  # noqa: BLE001
        return {}
    out = {f"0:{k}": repr(v) for k, v in exif.items() if k not in (0x8769, 0x8825)}
    for ifd in (0x8769, 0x8825):
        out.update({f"{ifd}:{k}": repr(v) for k, v in exif.get_ifd(ifd).items()})
    return out


def main() -> None:
    root = isolate()
    import asyncio  # noqa: F401  (F79: before app)
    import app.raw as raw_mod
    from app.api.media.geotagging import _write_block_reason
    from app.config import settings
    from app.config.schema import GeneralSettings
    from app.media_files import update_exif_gps

    assert_isolated(root)
    if OUT.exists():
        shutil.rmtree(OUT)
    (OUT / "inputs").mkdir(parents=True)
    (OUT / "python").mkdir()
    inputs = make_inputs(OUT / "inputs")
    sidecar_suffixes = {".gif", ".tif", ".bmp", ".heic", ".arw"}

    cases = []
    with tempfile.TemporaryDirectory() as temp:
        work = Path(temp)
        general = GeneralSettings(data_dir=work, media_dirs=[{"path": str(work)}])
        with patch.object(settings, "general", general):
            for source in inputs:
                for n, (lat, lon) in enumerate(COORDS):
                    case = f"{source.stem}_{n}"
                    copy = work / f"{case}{source.suffix}"
                    shutil.copyfile(source, copy)
                    row = {"case": case, "input": source.name, "lat": lat, "lon": lon,
                           "target": "sidecar" if source.suffix in sidecar_suffixes else "file"}
                    if row["target"] == "sidecar":
                        # unpatched Python: what happened to the original
                        try:
                            update_exif_gps(str(copy), lon, lat)
                            row["python_error"] = None
                        except Exception as exc:  # noqa: BLE001
                            row["python_error"] = type(exc).__name__
                        row["python_changed_original"] = copy.read_bytes() != source.read_bytes()
                        shutil.copyfile(source, copy)
                        for leftover in work.glob(f"{case}*.xmp"):
                            leftover.unlink()
                        # fixed: the RAW branch for every sidecar format
                        with patch.object(raw_mod, "RAW_SUFFIXES", raw_mod.RAW_SUFFIXES | {source.suffix}):
                            update_exif_gps(str(copy), lon, lat)
                        row["sidecar"] = Path(str(copy) + ".xmp").read_text(encoding="utf-8")
                    else:
                        update_exif_gps(str(copy), lon, lat)
                        shutil.copyfile(copy, OUT / "python" / copy.name)
                        row["gps"] = gps_of(copy)
                        before, after = tags_of(source), tags_of(copy)
                        row["python_lost_tags"] = sorted(k for k in before if k not in after)
                    cases.append(row)
                    print(case, row["target"], row.get("gps") or row.get("python_changed_original"),
                          len(row.get("python_lost_tags", [])))

            # _write_block_reason
            reasons = []
            ok = work / "ok.jpg"
            shutil.copyfile(inputs[0], ok)
            ro = work / "readonly.jpg"
            shutil.copyfile(inputs[0], ro)
            os.chmod(ro, stat.S_IREAD)
            for name, path in [("writable", ok), ("read_only_attribute", ro), ("missing", work / "gone.jpg")]:
                reasons.append({"name": name, "file": path.name, "sidecars": False,
                                "reason": _write_block_reason(path)})
            general.write_xmp_sidecars = True
            sidecar = work / "ok.jpg.xmp"
            sidecar.write_text("<x/>")
            os.chmod(sidecar, stat.S_IREAD)
            reasons.append({"name": "read_only_sidecar", "file": "ok.jpg", "sidecars": True,
                            "readonly_sidecar": True, "reason": _write_block_reason(ok)})
            os.chmod(sidecar, stat.S_IREAD | stat.S_IWRITE)
            general.write_xmp_sidecars = False
            os.chmod(ro, stat.S_IREAD | stat.S_IWRITE)
            general.media_dirs[0].read_only = True
            reasons.append({"name": "media_dir_read_only", "file": "ok.jpg", "sidecars": False,
                            "media_dir_read_only": True, "reason": _write_block_reason(ok)})
            for r in reasons:
                if r["reason"]:
                    r["reason"] = r["reason"].replace(str(work), "{dir}").replace(repr(str(work))[1:-1], "{dir_repr}")
            print(json.dumps(reasons, indent=1))

    with open(OUT / "geotag.json", "w", encoding="utf-8", newline="") as stream:
        json.dump({"cases": cases, "block_reasons": reasons}, stream, indent=1, ensure_ascii=False)
    print(f"{len(cases)} cases -> {OUT}")


if __name__ == "__main__":
    main()
