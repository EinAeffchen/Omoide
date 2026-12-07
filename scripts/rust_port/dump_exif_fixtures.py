"""EXIF extraction (P3-5 reference).

Writes `fixtures/out/exif/`:
- `exif.json`, per manifest item and per generated `extras/` file:
  - `record`: the `ExifData` fields `ExifProcessor._process_image` /
    `_process_video` would add (`null`: nothing added, i.e. the marker row)
  - `fixed`: `record` with the port's fixes patched into Python (PLAN.md
    §16.1): F94 trailing NULs stripped (and trailing spaces of make/model), F95 UTF-8 strings decoded as
    UTF-8, F96 a multi-value `ISOSpeedRatings` takes its first value, F97
    an empty video model is `null`, F98 a bad value (NaN, not a number, a
    GPS coordinate without 1-3 finite parts or out of range, an
    unparsable video date) drops only its field, F99 RAW EXIF comes from
    the RAW file itself (Pillow `Exif.load` on the TIFF container) instead
    of LibRaw's synthetic header in the preview
  - `taken`: `media_files._read_exif_datetime` (images) or
    `_parse_video_creation_time(creation_time)` (videos, local time);
    `taken_fixed` the same with F99 (RAW: the container's EXIF)
- `extras/`: synthetic JPEG/PNG/WebP files with crafted EXIF (piexif) and
  MP4s with container tags (ffmpeg), for the edge cases the manifest lacks

Runs on a throwaway profile through `_isolate`; reads only fixture media.

    .venv/Scripts/python -I -W ignore scripts/rust_port/dump_exif_fixtures.py
"""
from __future__ import annotations

import json
import math
import shutil
import subprocess
import sys
from pathlib import Path
from types import SimpleNamespace

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _isolate import REPO_ROOT, assert_isolated, isolate  # noqa: E402

FIXTURES = REPO_ROOT / "docs" / "rust-port" / "fixtures"
OUT = FIXTURES / "out" / "exif"


def make_extras(folder: Path, ffmpeg: str) -> list[dict]:
    import piexif
    from PIL import Image

    folder.mkdir(parents=True)
    made = []

    def jpeg(name: str, zeroth=None, exif=None, gps=None, fmt="JPEG") -> None:
        data = piexif.dump({"0th": zeroth or {}, "Exif": exif or {}, "GPS": gps or {}, "1st": {}, "thumbnail": None})
        suffix = {"JPEG": "jpg", "PNG": "png", "WEBP": "webp"}[fmt]
        path = folder / f"{name}.{suffix}"
        Image.new("RGB", (64, 48), (90, 120, 150)).save(path, format=fmt, exif=data)
        made.append({"id": f"extra_{name}", "kind": "image", "path": str(path)})

    T, E, G = piexif.ImageIFD, piexif.ExifIFD, piexif.GPSIFD
    jpeg("full", {T.Make: b"Canon", T.Model: b"EOS R5", T.DateTime: b"2021:01:01 00:00:00"},
         {E.DateTimeOriginal: b"2022:03:04 05:06:07", E.ISOSpeedRatings: 400, E.ExposureTime: (1, 125),
          E.FNumber: (28, 10), E.FocalLengthIn35mmFilm: 35},
         {G.GPSLatitudeRef: b"S", G.GPSLatitude: ((33, 1), (52, 1), (1234, 100)),
          G.GPSLongitudeRef: b"W", G.GPSLongitude: ((151, 1), (12, 1), (3, 1))})
    jpeg("iso_tuple", {T.Make: b"Nikon"}, {E.ISOSpeedRatings: (100, 200), E.FNumber: (4, 1)})
    jpeg("zero_den", {T.Model: b"Zero"}, {E.ExposureTime: (1, 0), E.FNumber: (0, 0)},
         {G.GPSLatitudeRef: b"N", G.GPSLatitude: ((10, 1), (0, 0), (0, 1)),
          G.GPSLongitudeRef: b"E", G.GPSLongitude: ((20, 1), (30, 1), (0, 1))})
    jpeg("nul_padding", {T.Make: b"Canon\x00\x00", T.Model: b"A\x00B"})
    jpeg("utf8_make", {T.Make: "Café".encode("utf-8")}, {E.ExposureTime: (1, 3)})
    jpeg("bad_date", {T.DateTime: b"2020:02:02 02:02:02"}, {E.DateTimeOriginal: b"0000:00:00 00:00:00"})
    jpeg("blank_date", {}, {E.DateTimeOriginal: b"    :  :     :  :  "})
    jpeg("datetime_only", {T.DateTime: b"2019:12:31 23:59:58"}, {E.FocalLengthIn35mmFilm: 0})
    jpeg("exposure_whole", {}, {E.ExposureTime: (2, 1), E.FNumber: (1, 1)})
    jpeg("gps_no_ref", {}, {}, {G.GPSLatitude: ((1, 1), (2, 1), (3, 1))})
    jpeg("gps_two_parts", {}, {}, {G.GPSLatitudeRef: b"N", G.GPSLatitude: ((48, 1), (30, 1)),
                                   G.GPSLongitudeRef: b"W", G.GPSLongitude: ((2, 1), (15, 1), (0, 1))})
    jpeg("gps_out_of_range", {T.Make: b"Range"}, {E.FNumber: (0, 0), E.FocalLengthIn35mmFilm: 50},
         {G.GPSLatitudeRef: b"N", G.GPSLatitude: ((95, 1), (0, 1), (0, 1)),
          G.GPSLongitudeRef: b"E", G.GPSLongitude: ((10, 1), (0, 1), (0, 1))})
    jpeg("gps_no_fix", {T.Model: b"NoFix"}, {E.ExposureTime: (0, 0)},
         {G.GPSLatitudeRef: b"N", G.GPSLatitude: ((0, 0), (0, 0), (0, 0)),
          G.GPSLongitudeRef: b"E", G.GPSLongitude: ((0, 0), (0, 0), (0, 0))})
    jpeg("png_exif", {T.Make: b"PngCam"}, {E.DateTimeOriginal: b"2018:08:08 08:08:08"}, fmt="PNG")
    jpeg("webp_exif", {T.Make: b"WebpCam"}, {E.ISOSpeedRatings: 50}, fmt="WEBP")
    plain = folder / "no_exif.jpg"
    Image.new("RGB", (32, 32)).save(plain)
    made.append({"id": "extra_no_exif", "kind": "image", "path": str(plain)})

    def video(name: str, tags: dict) -> None:
        path = folder / f"{name}.mp4"
        cmd = [ffmpeg, "-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i", "color=c=gray:s=64x48:d=0.5",
               "-c:v", "libx264", "-pix_fmt", "yuv420p", "-movflags", "use_metadata_tags"]
        for k, v in tags.items():
            cmd += ["-metadata", f"{k}={v}"]
        subprocess.run(cmd + ["-y", str(path)], check=True)
        made.append({"id": f"extra_{name}", "kind": "video", "path": str(path)})

    video("android", {"location": "+52.5200+013.4050/", "creation_time": "2024-05-01T12:34:56.000000Z",
                      "com.android.manufacturer": "Google", "com.android.model": " Pixel 8 "})
    video("apple", {"com.apple.quicktime.location.ISO6709": "-33.8688+151.2093+012.000/",
                    "com.apple.quicktime.model": " iPhone 15 ", "creation_time": "2023-12-24T20:00:00+0100"})
    video("bad_location", {"location": "somewhere", "creation_time": "2022-06-01 08:00:00"})
    video("no_tags", {})
    return made


def nan_safe(value):
    """JSON has no NaN: write it as the string "nan"."""
    return "nan" if isinstance(value, float) and value != value else value


def main() -> None:
    root = isolate()
    # app.subprocess_helpers replaces subprocess.Popen with a function on
    # Windows (PLAN.md §16 F79); asyncio must be imported before that.
    import asyncio  # noqa: F401

    from app import media_files
    from app.ffmpeg import ensure_ffmpeg_available
    from app.processors import exif as exif_mod
    from app.raw import RAW_SUFFIXES, open_image

    assert_isolated(root)
    items = json.loads((FIXTURES / "manifest.json").read_text(encoding="utf-8"))["items"]
    if OUT.exists():
        shutil.rmtree(OUT)
    OUT.mkdir(parents=True)
    ffmpeg = str(ensure_ffmpeg_available())
    extras = make_extras(OUT / "extras", ffmpeg)

    class Session:
        def __init__(self):
            self.added = []

        def add(self, rec):
            self.added.append(rec)

    exif_mod.safe_commit = lambda session: None
    processor = exif_mod.ExifProcessor()

    def record(session: Session):
        if not session.added:
            return None
        rec = session.added[-1]
        ts = rec.timestamp
        return {
            "make": rec.make, "model": rec.model,
            "timestamp": ts.isoformat() if ts else None,
            "timestamp_tz": ts.utcoffset().total_seconds() if ts and ts.tzinfo else None,
            "iso": rec.iso, "exposure_time": rec.exposure_time, "aperture": rec.aperture,
            "focal_length": nan_safe(rec.focal_length), "lat": nan_safe(rec.lat), "lon": nan_safe(rec.lon),
        }

    original_read = exif_mod._read_image_exif

    def fix_text(value):
        if not isinstance(value, str):
            return value
        value = value.rstrip("\x00")
        try:
            return value.encode("latin-1").decode("utf-8")
        except (UnicodeEncodeError, UnicodeDecodeError):
            return value

    def finite(value):
        try:
            number = float(value)
        except (TypeError, ValueError):
            return None
        return number if math.isfinite(number) else None

    raw_exif = {}

    def container_exif(path: Path):
        """F99: the RAW file's own EXIF, as Pillow reads a TIFF."""
        from PIL import Image as PilImage
        exif = PilImage.Exif()
        exif.load(path.read_bytes())
        return SimpleNamespace(getexif=lambda: exif, _getexif=lambda: None)

    def fixed_read(img):
        if raw_exif.get("img") is not None:
            img = raw_exif["img"]
        named, gps = original_read(img)
        named = {k: fix_text(v) for k, v in named.items()}
        for key in ("Make", "Model"):  # F94: padding spaces too
            if key in named:
                named[key] = str(named[key]).rstrip() or None
        if isinstance(named.get("ISOSpeedRatings"), tuple):
            named["ISOSpeedRatings"] = named["ISOSpeedRatings"][0] if named["ISOSpeedRatings"] else None
        # F98: bad numbers drop their field
        for key in ("ISOSpeedRatings", "FNumber", "FocalLengthIn35mmFilm"):
            if named.get(key) and finite(named[key]) is None:
                named.pop(key)
        if "ISOSpeedRatings" in named and named["ISOSpeedRatings"]:
            named["ISOSpeedRatings"] = int(finite(named["ISOSpeedRatings"]))
        exp = named.get("ExposureTime")
        if exp and not isinstance(exp, str) and finite(exp) is None:
            named.pop("ExposureTime")
        return named, gps

    original_to_decimal = exif_mod._to_decimal

    def fixed_to_decimal(coord, ref):
        parts = coord if isinstance(coord, tuple) else (coord,)
        numbers = [finite(p) for p in parts]
        if not 1 <= len(numbers) <= 3 or any(n is None for n in numbers):
            return None
        numbers += [0.0] * (3 - len(numbers))
        dec = numbers[0] + numbers[1] / 60 + numbers[2] / 3600
        if isinstance(ref, bytes):
            ref = exif_mod._decode_bytes(ref)
        if abs(dec) > (90 if ref in ("N", "S") else 180):
            return None
        return dec if ref in ("N", "E") else -dec

    original_parser = exif_mod.parser

    class FixedParser:
        @staticmethod
        def parse(value):
            try:
                return original_parser.parse(value)
            except (ValueError, OverflowError):
                return None

    def run(item, media, session, fixed: bool):
        is_raw = Path(item["path"]).suffix.lower() in RAW_SUFFIXES
        raw_exif["img"] = container_exif(Path(item["path"])) if fixed and is_raw else None
        exif_mod._read_image_exif = fixed_read if fixed else original_read
        exif_mod._to_decimal = fixed_to_decimal if fixed else original_to_decimal
        exif_mod.parser = FixedParser if fixed else original_parser
        try:
            if item["kind"] == "image" and Path(item["path"]).suffix.lower() != ".gif":
                with open_image(Path(item["path"])) as img:
                    processor._process_image(img, session, media)
            else:
                processor._process_video(media, session)
                if fixed and session.added and not session.added[-1].model:
                    session.added[-1].model = None
        finally:
            exif_mod._read_image_exif = original_read
            exif_mod._to_decimal = original_to_decimal
            exif_mod.parser = original_parser

    res = {}
    for item in items + extras:
        path = Path(item["path"])
        media = SimpleNamespace(id=1, path=str(path), filename=path.name)
        session = Session()
        row = {"kind": item["kind"], "path": str(path)}
        run(item, media, session, False)
        fixed_session = Session()
        run(item, media, fixed_session, True)
        if item["kind"] == "image" and path.suffix.lower() != ".gif":
            with open_image(path) as img:
                row["taken"] = media_files._read_exif_datetime(img)
            row["taken_fixed"] = (media_files._read_exif_datetime(container_exif(path))
                                  if path.suffix.lower() in RAW_SUFFIXES else row["taken"])
        else:
            probe = media_files._ffprobe_json(path) or {}
            creation = (probe.get("format", {}).get("tags") or {}).get("creation_time")
            parsed = media_files._parse_video_creation_time(str(creation)) if creation else None
            row["taken"] = parsed.isoformat() if parsed else None
            row["taken_fixed"] = row["taken"]
        row["record"] = record(session)
        row["fixed"] = record(fixed_session)
        res[item["id"]] = row
        print(item["id"], json.dumps(row["record"])[:150], row["taken"])
    out = {"items": res, "extras": extras}
    (OUT / "exif.json").write_text(json.dumps(out, indent=1, default=str), encoding="utf-8")
    print(f"{len(res)} items -> {OUT}")


if __name__ == "__main__":
    main()
