"""Import real media into a throwaway profile and check it (VERIFY-2).

Starts `omoide-server` with its own APPDATA under `<work>`, adds `<media>` as
a read-only library folder, scans it, processes it, and then checks every
file against an independent reference:

- videos: ffprobe's displayed size (rotation applied) and duration, and the
  first scene's thumbnail against ffmpeg's own autorotated frame at that time;
- HEIC: pillow-heif's EXIF-transposed size and pixels;
- RAW: LibRaw's embedded preview (rawpy `extract_thumb`) with LibRaw's
  `flip`, which is what Python Omoide displayed;
- anything else: Pillow's EXIF-transposed size and pixels.

Pixels are compared as 64x64 grayscale after resizing both to that size; the
mean absolute difference (0-255) catches wrong orientation, wrong preview
choice, colour-range mistakes and broken HDR tone mapping. A contact sheet
with reference and Omoide thumbnails side by side lands in `<work>`.

Needs ffmpeg/ffprobe on PATH and a Python with rawpy, pillow-heif, Pillow and
numpy. The media folder is only read.

    python -I scripts/rust_port/verify_real_media.py <media> <work> --server <exe> \
        --runtime <dir with onnxruntime.dll and libheif.dll> [--port 8290]
"""
from __future__ import annotations

import argparse
import io
import json
import os
import shutil
import sqlite3
import subprocess
import sys
import time
import urllib.request
from pathlib import Path

import numpy as np
import rawpy
from PIL import Image, ImageDraw, ImageOps
from pillow_heif import register_heif_opener

register_heif_opener()

RAW = {".arw", ".cr2", ".cr3", ".nef", ".nrw", ".raf", ".dng", ".rw2", ".orf", ".pef", ".srw", ".raw"}
VIDEO = {".mp4", ".mov", ".mkv", ".webm", ".avi", ".ts", ".mpeg", ".wmv", ".flv"}
# LibRaw's flip → the PIL transpose that displays the preview upright.
FLIP = {0: None, 3: Image.Transpose.ROTATE_180, 5: Image.Transpose.ROTATE_90,
        6: Image.Transpose.ROTATE_270}
PIXEL_LIMIT = 24.0  # mean abs diff on 64x64 gray; orientation errors give 40+


def api(port: int, path: str, body: dict | None = None, method: str | None = None):
    data = None if body is None else json.dumps(body).encode()
    request = urllib.request.Request(f"http://127.0.0.1:{port}{path}", data=data, method=method,
                                     headers={"Content-Type": "application/json"})
    with urllib.request.urlopen(request, timeout=60) as response:
        return json.loads(response.read() or b"null")


def wait_idle(port: int, timeout: float) -> None:
    deadline = time.time() + timeout
    time.sleep(2)
    while time.time() < deadline:
        if not api(port, "/api/tasks/active"):
            return
        time.sleep(3)
    raise SystemExit("tasks did not finish in time")


def gray(image: Image.Image) -> np.ndarray:
    return np.asarray(image.convert("L").resize((64, 64), Image.Resampling.BILINEAR), dtype=np.float32)


def ffprobe(path: Path) -> dict:
    out = subprocess.run(["ffprobe", "-v", "error", "-print_format", "json", "-show_streams",
                          "-show_format", str(path)], capture_output=True, text=True, encoding="utf-8")
    info = json.loads(out.stdout or "{}")
    video = next((s for s in info.get("streams", []) if s.get("codec_type") == "video"), {})
    rotation = 0
    for side in video.get("side_data_list", []):
        rotation = int(side.get("rotation", rotation))
    w, h = video.get("width"), video.get("height")
    if rotation % 180:
        w, h = h, w
    return {"size": (w, h), "duration": float(info.get("format", {}).get("duration") or 0),
            "start": float(info.get("format", {}).get("start_time") or 0),
            "codec": video.get("codec_name"), "transfer": video.get("color_transfer"),
            "rotation": rotation}


def ffmpeg_frame(path: Path, seconds: float, hdr: bool) -> Image.Image | None:
    # Input seeking (`-ss` before `-i`) counts from the first frame, like
    # Omoide's scene times, so container start offsets need no correction.
    # HLG/PQ frames are tone-mapped to SDR, as a viewer would show them.
    out = None
    if hdr:
        out = subprocess.run(["ffmpeg", "-v", "error", "-ss", f"{seconds:.3f}", "-i", str(path),
                          "-frames:v", "1", "-vf", "zscale=t=linear:npl=100,format=gbrpf32le,"
                          "zscale=p=bt709,tonemap=hable,zscale=t=bt709:m=bt709:r=tv,format=rgb24",
                          "-f", "image2pipe", "-vcodec", "png", "-"], capture_output=True)
    if out is None or not out.stdout:  # SDR input or no zscale: plain decode
        out = subprocess.run(["ffmpeg", "-v", "error", "-ss", f"{seconds:.3f}", "-i", str(path),
                              "-frames:v", "1", "-f", "image2pipe", "-vcodec", "png", "-"],
                             capture_output=True)
    return Image.open(io.BytesIO(out.stdout)).convert("RGB") if out.stdout else None


def reference(path: Path) -> tuple[str, Image.Image | None, dict]:
    suffix = path.suffix.lower()
    if suffix in RAW:
        with rawpy.imread(str(path)) as raw:
            flip = raw.sizes.flip
            try:
                thumb = raw.extract_thumb()
            except Exception as error:  # LibRaw finds no preview
                return "raw", None, {"error": f"libraw: {error}"}
        if thumb.format == rawpy.ThumbFormat.JPEG:
            image = Image.open(io.BytesIO(thumb.data))
        else:
            image = Image.fromarray(thumb.data)
        if FLIP.get(flip):
            image = image.transpose(FLIP[flip])
        return "raw", image.convert("RGB"), {"flip": flip, "preview": image.size}
    image = Image.open(path)
    image = ImageOps.exif_transpose(image)
    return ("heic" if suffix in {".heic", ".heif"} else "image"), image.convert("RGB"), {}


def find_thumb(data_dir: Path, rel: str | None) -> Path | None:
    if not rel:
        return None
    for base in (data_dir, data_dir / ".omoide", data_dir / ".omoide" / "thumbnails", data_dir / "thumbnails"):
        if (base / rel).is_file():
            return base / rel
    hits = list(data_dir.rglob(Path(rel).name))
    return hits[0] if hits else None


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("media", type=Path)
    parser.add_argument("work", type=Path)
    parser.add_argument("--server", type=Path, required=True)
    parser.add_argument("--runtime", type=Path, required=True)
    parser.add_argument("--port", type=int, default=8290)
    parser.add_argument("--timeout", type=float, default=7200)
    parser.add_argument("--reuse", action="store_true", help="check an existing import again")
    args = parser.parse_args()
    appdata = args.work / "appdata"
    if not args.reuse and args.work.exists():
        shutil.rmtree(args.work)
    appdata.mkdir(parents=True, exist_ok=True)
    env = {**os.environ, "APPDATA": str(appdata), "ORT_DYLIB_PATH": str(args.runtime / "onnxruntime.dll"),
           "OMOIDE_LIBHEIF_PATH": str(args.runtime / "libheif.dll"),
           "PATH": str(args.runtime) + os.pathsep + os.environ["PATH"]}
    log = open(args.work / "server.log", "a", encoding="utf-8")
    server = subprocess.Popen([str(args.server), "--host", "127.0.0.1", "--port", str(args.port)],
                              env=env, stdout=log, stderr=subprocess.STDOUT,
                              creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
    try:
        for _ in range(200):
            try:
                config = api(args.port, "/api/config/")
                break
            except OSError:
                time.sleep(0.3)
        else:
            raise SystemExit("server did not start")
        data_dir = Path(config["general"]["data_dir"])
        if not args.reuse:
            # The scan skips files modified within `file_settle_seconds`
            # ("still being written"): wait until fresh copies have settled.
            settle = float(config.get("scan", {}).get("file_settle_seconds", 0)) + 2
            newest = max((p.stat().st_mtime for p in args.media.rglob("*") if p.is_file()), default=0)
            time.sleep(max(0.0, newest + settle - time.time()))
            config["general"]["media_dirs"] = [{"path": str(args.media.resolve()), "read_only": True}]
            api(args.port, "/api/config/", config)
            started = time.time()
            api(args.port, "/api/tasks/scan", {})
            wait_idle(args.port, args.timeout)
            api(args.port, "/api/tasks/process_media", {})
            wait_idle(args.port, args.timeout)
            print(f"import and processing: {time.time() - started:.0f} s", flush=True)
    finally:
        server.terminate()
        server.wait(timeout=30)
    db_path = next((data_dir / "database").glob("*.db"))
    db = sqlite3.connect(f"file:{db_path}?mode=ro", uri=True)
    db.row_factory = sqlite3.Row
    rows = {Path(r["path"]).resolve(): r for r in db.execute("SELECT * FROM media")}
    results, sheet = [], []
    for path in sorted(p for p in args.media.rglob("*") if p.is_file()):
        row = rows.get(path.resolve())
        entry: dict = {"file": str(path.relative_to(args.media)), "problems": []}
        results.append(entry)
        if row is None:
            entry["problems"].append("not imported")
            continue
        entry.update(width=row["width"], height=row["height"], duration=row["duration"],
                     phash=bool(row["phash"]), error=row["processing_error"],
                     created_at=row["created_at"])
        exif = db.execute("SELECT make, model, timestamp, lat, lon FROM exifdata WHERE media_id = ?",
                          (row["id"],)).fetchone()
        entry["exif"] = dict(exif) if exif else None
        scenes = db.execute("SELECT start_time, end_time, thumbnail_path FROM scene WHERE media_id = ? "
                            "ORDER BY start_time", (row["id"],)).fetchall()
        faces = db.execute("SELECT COUNT(*) FROM face WHERE media_id = ?", (row["id"],)).fetchone()[0]
        entry.update(scenes=len(scenes), faces=faces,
                     embedded=bool(row["embeddings_created"]), tagged=bool(row["ran_auto_tagging"]))
        if row["processing_error"]:
            entry["problems"].append(f"processing error: {row['processing_error']}")
        if not row["phash"]:
            entry["problems"].append("no phash")
        if not row["embeddings_created"]:
            entry["problems"].append("no CLIP embedding")
        thumb_path = find_thumb(data_dir, row["thumbnail_path"])
        if path.suffix.lower() in VIDEO:
            probe = ffprobe(path)
            entry["ffprobe"] = probe
            if (row["width"], row["height"]) != tuple(probe["size"]):
                entry["problems"].append(f"size {row['width']}x{row['height']} vs ffprobe {probe['size']}")
            if row["duration"] is None or abs(row["duration"] - probe["duration"]) > 0.25:
                entry["problems"].append(f"duration {row['duration']} vs ffprobe {probe['duration']:.3f}")
            if not scenes:
                entry["problems"].append("no scenes")
            at = scenes[0]["start_time"] if scenes else 0
            ref = ffmpeg_frame(path, at, probe["transfer"] in ("arib-std-b67", "smpte2084"))
            kind = "video"
            if scenes:
                thumb_path = find_thumb(data_dir, scenes[0]["thumbnail_path"]) or thumb_path
        else:
            kind, ref, info = reference(path)
            entry["reference"] = info
            if ref is not None and (row["width"], row["height"]) != ref.size and kind != "raw":
                entry["problems"].append(f"size {row['width']}x{row['height']} vs reference {ref.size}")
            if "error" in info:
                entry["problems"].append(info["error"])
        entry["kind"] = kind
        if thumb_path is None:
            entry["problems"].append("no thumbnail")
            continue
        thumb = Image.open(thumb_path).convert("RGB")
        entry["thumbnail"] = thumb.size
        if ref is not None:
            ref_landscape = ref.width >= ref.height
            if (thumb.width >= thumb.height) != ref_landscape and abs(ref.width - ref.height) > ref.width * 0.05:
                entry["problems"].append(f"thumbnail {thumb.size} orientation differs from reference {ref.size}")
            diff = float(np.abs(gray(thumb) - gray(ref)).mean())
            entry["pixel_diff"] = round(diff, 2)
            if diff > PIXEL_LIMIT:
                entry["problems"].append(f"thumbnail differs from reference: mean abs diff {diff:.1f}")
            sheet.append((entry["file"], ref, thumb, diff))
    report = {"media": str(args.media), "files": len(results),
              "problems": sum(bool(r["problems"]) for r in results), "results": results}
    with open(args.work / "report.json", "w", encoding="utf-8", newline="\n") as stream:
        json.dump(report, stream, indent=1, default=str)
    if sheet:
        cell = 200
        canvas = Image.new("RGB", (cell * 2 + 10, (cell + 16) * len(sheet)), "white")
        draw = ImageDraw.Draw(canvas)
        for i, (name, ref, thumb, diff) in enumerate(sheet):
            y = i * (cell + 16)
            for j, image in enumerate((ref, thumb)):
                image = image.copy()
                image.thumbnail((cell, cell))
                canvas.paste(image, (j * (cell + 10), y + 14))
            draw.text((2, y), f"{name}  diff {diff:.1f}", fill="black")
        canvas.save(args.work / "contact_sheet.jpg", quality=85)
    for r in results:
        print(("FAIL " if r["problems"] else "ok   ") + r["file"], "; ".join(r["problems"]))
    print(f"{report['files']} files, {report['problems']} with problems")


if __name__ == "__main__":
    sys.exit(main())
