"""Exercise a running desktop build against its explicitly disposable profile.

Start omoide-desktop --config-dir <repo>/out/<fresh-directory>, then run this
helper. It refuses other profiles. Native dialog/window checks are performed
in the actual OS WebView separately. No Python app imports.
"""
import argparse
import io
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys
import time
from urllib.parse import quote, urlparse
from urllib.request import Request, urlopen

from PIL import Image, ImageChops, ImageStat
import pillow_heif


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--url", required=True)
    parser.add_argument("--profile", type=Path, required=True)
    parser.add_argument("--models", type=Path, help="Copy the reference CLIP cache; require real accelerated inference")
    parser.add_argument("--ffmpeg", default="ffmpeg")
    args = parser.parse_args()
    repo = Path(__file__).resolve().parents[2]
    profile = args.profile.resolve(strict=True)
    assert profile.is_relative_to((repo / "out").resolve()), "Only disposable workspace out/ profiles are allowed"
    parsed = urlparse(args.url)
    assert parsed.scheme == "http" and parsed.hostname == "127.0.0.1" and parsed.port
    report = {"profile":str(profile), "url":args.url, "checks":[]}

    def check(name, condition=True):
        assert condition, name
        report["checks"].append(name)
        print("PASS", name, flush=True)

    def request(path, payload=None, method=None, headers=None):
        with urlopen(Request(args.url + path, data=json.dumps(payload).encode() if payload is not None else None,
                             method=method, headers={"Content-Type":"application/json", **(headers or {})}), timeout=180) as response:
            return response.read(), response.headers

    def api(path, payload=None, method=None):
        raw, _ = request(path, payload, method)
        return json.loads(raw) if raw else None

    settings = api("/api/config/")
    check("Desktop runtime and explicit isolated profile", settings["general"]["is_binary"]
          and not settings["general"]["is_docker"] and Path(settings["general"]["data_dir"]).resolve() == profile
          and Path(settings["general"]["models_dir"]).resolve() == profile / "models")
    media = profile / "smoke-media"
    media.mkdir(exist_ok=False)
    pillow_heif.register_heif_opener()
    photo = Image.new("RGB", (640, 480))
    photo.putdata([((x // 4) % 256, (y // 2) % 256, (x+y) % 256) for y in range(480) for x in range(640)])
    photo.save(media / "gradient.png")
    photo.save(media / "gradient.heic", quality=85)
    subprocess.run([args.ffmpeg,"-hide_banner","-loglevel","error","-f","lavfi","-i","testsrc2=size=320x240:rate=10",
                    "-t","2","-c:v","libx264",str(media / "video.mp4")],check=True)
    if args.models:
        relative = Path("clip/XLM-Roberta-Base-ViT-B-32__laion5b_s13b_b90k")
        shutil.copytree(args.models / relative, profile / "models" / relative,
                        ignore=shutil.ignore_patterns("tensorrt"))
    settings["general"].update(media_dirs=[{"path":str(media),"read_only":False}], update_check_repo=None)
    settings["scan"].update(file_settle_seconds=0, auto_scan=False)
    settings["processors"].update(image_embedding_processor_active=bool(args.models), face_processor_active=False, prefer_gpu=True)
    settings["tagging"]["auto_tagging"] = False
    api("/api/config/", {"settings":settings})
    api("/api/config/reload", method="POST")

    def task(path):
        row = api(path, method="POST")
        end = time.monotonic() + 300
        while time.monotonic() < end:
            row = api("/api/tasks/" + row["id"])
            if row["status"] in ("completed","failed","cancelled"):
                check(path, row["status"] == "completed")
                return
            time.sleep(0.5)
        raise TimeoutError(row)

    task("/api/tasks/scan")
    items = api("/api/media/")["items"]
    check("Scan imports PNG, HEIC and video", {i["filename"] for i in items} == {"gradient.png","gradient.heic","video.mp4"})
    for item in items:
        jpeg, _ = request("/thumbnails/" + quote(item["thumbnail_path"]))
        check("Thumbnail: " + item["filename"], jpeg[:2] == b"\xff\xd8")
        if item["filename"] == "gradient.heic":
            with Image.open(media / "gradient.heic") as reference:
                expected = reference.convert("RGB")
                expected.thumbnail((360,-1))
                buffer = io.BytesIO()
                expected.save(buffer,format="JPEG")
            diff = ImageChops.difference(Image.open(io.BytesIO(jpeg)).convert("RGB"),Image.open(io.BytesIO(buffer.getvalue())).convert("RGB"))
            report["heif_difference"] = {"mean":sum(ImageStat.Stat(diff).mean)/3, "max":max(b for a,b in diff.getextrema())}
            check("Reference HEIF thumbnail pixels", report["heif_difference"]["mean"] <= 0.5 and report["heif_difference"]["max"] <= 8)
    if args.models:
        task("/api/tasks/process_media")
        check("Actual CLIP text inference", "media" in api("/api/search/combined?query=colorful%20gradient&limit=30"))
        providers = re.findall(r"Loaded ([^\r\n]+?) with providers \[([^\]]+)\]", (profile / "logs/omoide.log").read_text(encoding="utf-8"))
        report["providers"] = providers
        expected = "DmlExecutionProvider" if sys.platform == "win32" else "CoreMLExecutionProvider"
        check("Native accelerated inference: " + expected, any(expected in p for _,p in providers))
    html, _ = request("/images")
    check("Packaged SPA and runtime config", b"window.runtimeConfig" in html and b"/static/assets/" in html)
    static = Path(settings["general"]["static_dir"])
    wasm = next((static / "assets").glob("*.wasm"))
    raw, headers = request("/static/assets/" + wasm.name, headers={"Accept-Encoding":"br"})
    check("Release Brotli WASM", headers.get("Content-Encoding") == "br" and len(raw) <= 3_000_000)
    raw, _ = request("/static/assets/" + wasm.name, headers={"Accept-Encoding":"identity"})
    check("Identity WASM", raw[:4] == b"\0asm")
    (profile / "desktop-smoke.json").write_text(json.dumps(report,indent=2)+"\n",encoding="utf-8")
    print(profile / "desktop-smoke.json")


if __name__ == "__main__":
    main()
