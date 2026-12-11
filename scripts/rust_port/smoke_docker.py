"""Verify a locally built Rust image through the existing Compose interface.

No app imports or real profiles. Every mount and env file is created in a new
out/docker-smoke directory, retained with the report. Containers are removed.
Requires Pillow + pillow-heif (the development venv provides both).
"""
import argparse
import hashlib
import io
import json
import os
from pathlib import Path
import re
import shutil
import socket
import sqlite3
import struct
import subprocess
import tempfile
import time
from urllib.error import HTTPError, URLError
from urllib.parse import quote
from urllib.request import Request, urlopen

from PIL import Image, ImageChops, ImageStat
import pillow_heif


def clip_vectors(database):
    """Read only a stopped DB copy, never the service's bind-mounted WAL DB."""
    import sqlite_vec
    db = sqlite3.connect(database)
    try:
        db.enable_load_extension(True)
        sqlite_vec.load(db)
        return dict(db.execute("SELECT media.filename, embedding FROM media_embeddings "
                               "JOIN media ON media.id = media_embeddings.media_id").fetchall())
    finally:
        db.close()


def engine_snapshot(models):
    snapshot = {}
    for path in sorted(models.rglob("*.engine")):
        assert "tensorrt" in path.parts, path
        with path.open("rb") as stream:
            snapshot[path.relative_to(models).as_posix()] = {
                "bytes": path.stat().st_size, "mtime_ns": path.stat().st_mtime_ns,
                "sha256": hashlib.file_digest(stream, "sha256").hexdigest(),
            }
    return snapshot


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--image", default="omoide-rust:local")
    parser.add_argument("--platform", choices=["linux/amd64", "linux/arm64"], default="linux/amd64")
    parser.add_argument("--models", type=Path, help="Copy a CLIP cache into the disposable profile and test CPU inference")
    parser.add_argument("--browser", action="store_true", help="Run the existing release Chrome UI suite (requires its npm dependencies)")
    parser.add_argument("--output-root", type=Path, help="Store new disposable profiles/reports on another disk when needed")
    gpu_mode = parser.add_mutually_exclusive_group()
    gpu_mode.add_argument("--gpu", action="store_true", help="Request NVIDIA devices, require TensorRT/CUDA and prove engine reuse after container replacement")
    gpu_mode.add_argument("--gpu-fallback", action="store_true", help="Prefer GPU in a GPU image without requesting a device; require CPU fallback")
    parser.add_argument("--reference-report", type=Path, help="Compare CLIP vectors to a previous smoke report's separate database-inspection copy")
    args = parser.parse_args()
    want_gpu = args.gpu or args.gpu_fallback
    if (want_gpu or args.reference_report) and not args.models:
        parser.error("GPU or reference-vector checks require --models")
    repo = Path(__file__).resolve().parents[2]
    reports = (args.output_root or repo / "out/docker-smoke").resolve()
    reports.mkdir(parents=True, exist_ok=True)
    prefix = args.platform.replace("/", "-") + ("-gpu" if want_gpu else "") + "-"
    root = Path(tempfile.mkdtemp(prefix=prefix, dir=reports))
    media, data = root / "media", root / "data"
    media.mkdir()
    data.mkdir()
    pillow_heif.register_heif_opener()
    photo = Image.new("RGB", (640, 480))
    photo.putdata([((x // 4) % 256, (y // 2) % 256, (x + y) % 256)
                   for y in range(480) for x in range(640)])
    photo.save(media / "gradient.png")
    photo.save(media / "gradient.heic", quality=85)
    with Image.open(media / "gradient.heic") as heic:
        reference = heic.convert("RGB")
        reference.save(root / "heic-original-reference.jpg", quality=92)
        # Match app/thumbnails.py exactly: Pillow's BICUBIC / reducing_gap=2.
        reference.thumbnail((360, -1))
        reference.save(root / "heic-reference.jpg")
    models = data / ".omoide/models"
    if args.models:
        source = args.models.resolve(strict=True) / "clip"
        if not source.is_dir():
            raise ValueError(f"Expected a CLIP cache: {source}")
        shutil.copytree(source, models / "clip", ignore=shutil.ignore_patterns("tensorrt"))

    config = {
        "scan": {"file_settle_seconds": 0, "skip_thumbnails_on_scan": False},
        "processors": {"image_embedding_processor_active": bool(args.models),
                       "face_processor_active": False, "prefer_gpu": want_gpu},
        "tagging": {"auto_tagging": False},
        "general": {"update_check_repo": None},
    }
    # JSON is valid YAML, and avoids importing the app's configuration code.
    (data / "config.yaml").write_text(json.dumps(config), encoding="utf-8")
    env_file = root / "app.env"
    env_file.write_text("OMOIDE_GENERAL__ENABLE_PEOPLE=false\n", encoding="utf-8")
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    project = root.name.replace("-", "")
    compose_env = root / "compose.env"
    compose_env.write_text("\n".join([
        f"PORT=127.0.0.1:{port}", f"ENV_FILE={env_file.as_posix()}",
        f"HOST_MEDIA_DIR={media.as_posix()}", f"HOST_DATA_DIR={data.as_posix()}",
        f"OMOIDE_RUST_IMAGE={args.image}", "APP_VERSION=0.7.7", "",
    ]), encoding="utf-8")
    override = root / "smoke.json"
    service = {
        "container_name": project, "platform": args.platform, "pull_policy": "never",
        "restart": "no",
    }
    if args.gpu_fallback:
        service["environment"] = {"NVIDIA_VISIBLE_DEVICES": "void"}
    override.write_text(json.dumps({"services": {"omoide": service}}), encoding="utf-8")
    compose = ["docker", "compose", "--project-name", project, "--env-file", str(compose_env),
               "-f", str(repo / "docker-compose.yml"), "-f", str(repo / "rust/compose.yaml")]
    if args.gpu:
        compose.extend(["-f", str(repo / "rust/compose.gpu.yaml")])
    compose.extend(["-f", str(override)])
    # Do not inherit the user's Compose substitution variables or .env file.
    env = {k: v for k, v in os.environ.items() if k not in {
        "PORT", "ENV_FILE", "HOST_MEDIA_DIR", "HOST_DATA_DIR", "OMOIDE_RUST_IMAGE",
        "COMPOSE_FILE", "COMPOSE_PROJECT_NAME", "COMPOSE_PROFILES", "APP_VERSION", "APP_UID", "APP_GID",
    }}
    env["MSYS_NO_PATHCONV"] = "1"
    temporary = root / "tmp"
    temporary.mkdir()
    env.update({"TEMP": str(temporary), "TMP": str(temporary), "TMPDIR": str(temporary)})

    def command(cmd, **kwargs):
        kwargs.setdefault("timeout", 120)
        try:
            return subprocess.run(cmd, cwd=repo, env=env, check=True, capture_output=True,
                                  text=True, encoding="utf-8", errors="replace", **kwargs).stdout
        except subprocess.CalledProcessError as e:
            (root / "command-failure.log").write_text(e.stdout + e.stderr, encoding="utf-8")
            raise

    base = f"http://127.0.0.1:{port}"
    results = {"image": args.image, "platform": args.platform, "checks": [], "root": str(root),
               "gpu": args.gpu, "gpu_fallback": args.gpu_fallback}

    def check(name, condition=True):
        if not condition:
            raise AssertionError(name)
        results["checks"].append(name)
        print(f"PASS {name}", flush=True)

    def request(path, method="GET", payload=None, headers=None, status=200):
        body = None if payload is None else json.dumps(payload).encode()
        h = dict(headers or {})
        if body is not None:
            h["Content-Type"] = "application/json"
        req = Request(base + path, data=body, headers=h, method=method)
        try:
            response = urlopen(req, timeout=30)
        except HTTPError as e:
            response = e
        raw = response.read()
        assert response.status == status, (path, response.status, raw[:400])
        return raw, response.headers

    def api(path, **kwargs):
        return json.loads(request(path, **kwargs)[0])

    def ready():
        end = time.monotonic() + 120
        while time.monotonic() < end:
            try:
                request("/")
                return
            except (URLError, OSError, AssertionError):
                time.sleep(1)
        raise TimeoutError("Container did not start")

    def task(path):
        launched = api(path, method="POST")
        end = time.monotonic() + 240
        while time.monotonic() < end:
            result = api("/api/tasks/" + launched["id"])
            if result["status"] in {"completed", "failed", "cancelled"}:
                assert result["status"] == "completed", result
                assert result.get("failure_count", 0) == 0, result
                return result
            time.sleep(0.5)
        raise TimeoutError(launched)

    try:
        resolved = json.loads(command(compose + ["config", "--format", "json"]))
        mounts = resolved["services"]["omoide"]["volumes"]
        check("Compose mounts only disposable data/media", all(
            Path(v["source"]).resolve().is_relative_to(root) for v in mounts))
        command(compose + ["up", "--no-build", "--pull", "never", "-d"])
        ready()
        check("Container runs as uid/gid 1000", command(["docker", "exec", project, "id", "-u"]).strip() == "1000"
              and command(["docker", "exec", project, "id", "-g"]).strip() == "1000")
        if want_gpu:
            check("GPU build flavor is advertised", command([
                "docker", "exec", project, "printenv", "OMOIDE_BUILD_FLAVOR"]).strip() == "gpu")
            command(["docker", "exec", project, "sh", "-c",
                     "for p in cuda tensorrt; do f=/app/libonnxruntime_providers_$p.so; "
                     "test -s \"$f\" && test ! -L \"$f\" || exit 1; done"])
            check("GPU provider libraries are real files")
            if args.gpu:
                dependencies = command(["docker", "exec", project, "sh", "-c",
                                        "ldd /app/libonnxruntime_providers_cuda.so; "
                                        "ldd /app/libonnxruntime_providers_tensorrt.so"])
                check("GPU provider dependencies resolve", "not found" not in dependencies)
        results["runtime_packages"] = command(["docker", "exec", project, "dpkg-query", "-W", "libde265-0", "ffmpeg", "libgomp1"]).strip()
        results["heif_library"] = command(["docker", "exec", project, "readlink", "-f", "/app/lib/libheif.so.1"]).strip()
        check("Reference libheif is packaged", results["heif_library"].endswith("libheif.so.1.23.6"))
        check("Runtime contains no compiler or Python app", command([
            "docker", "exec", project, "sh", "-c",
            "test ! -e /src && test ! -e /usr/local/cargo && test ! -e /app/app && echo clean"]).strip() == "clean")
        settings = api("/api/config/")
        general = settings["general"]
        check("Existing env-file and Docker paths", general["is_docker"] and not general["enable_people"]
              and general["data_dir"] == "/app/data" and general["static_dir"] == "/app/static"
              and general["models_dir"] == "/app/data/.omoide/models"
              and general["media_dirs"] == [{"path": "/app/media", "read_only": False}])
        html = request("/images")[0].decode()
        check("Dioxus SPA and injected runtime config", 'window.runtimeConfig' in html and '/static/assets/' in html)
        wasm = command(["docker", "exec", project, "sh", "-c", "find /app/static/assets -name '*.wasm'"]).strip()
        asset = "/static/assets/" + Path(wasm).name
        raw, headers = request(asset, headers={"Accept-Encoding": "br"})
        check("Brotli WASM within size budget", headers.get("Content-Encoding") == "br" and len(raw) <= 3_000_000)
        raw, headers = request(asset, headers={"Accept-Encoding": "identity"})
        check("Identity WASM fallback", headers.get("Content-Encoding") is None and raw[:4] == b"\0asm")
        if args.browser:
            env.update({"OMOIDE_WEB_TEST_URL": base, "OMOIDE_WEB_TEST_OUTPUT": str(root / "browser"),
                        "OMOIDE_WEB_TEST_RELEASE": "1"})
            browser_log = command(["node", str(repo / "rust/crates/omoide-web/tests/browser/smoke.mjs")])
            (root / "browser.log").write_text(browser_log, encoding="utf-8")
            check("Release Chrome UI suite")
        command(["docker", "exec", project, "ffmpeg", "-hide_banner", "-loglevel", "error", "-f", "lavfi",
                 "-i", "testsrc2=size=320x240:rate=10", "-t", "2", "-c:v", "libx264", "/app/media/video.mp4"])
        task("/api/tasks/scan")
        items = api("/api/media/")["items"]
        check("Real scan imports PNG, HEIC and video", {i["filename"] for i in items} == {"gradient.png", "gradient.heic", "video.mp4"})
        for item in items:
            jpeg = request("/thumbnails/" + quote(item["thumbnail_path"]))[0]
            check("Thumbnail: " + item["filename"], jpeg[:2] == b"\xff\xd8")
            if item["filename"] == "gradient.heic":
                got = Image.open(io.BytesIO(jpeg)).convert("RGB")
                with Image.open(root / "heic-reference.jpg") as expected:
                    diff = ImageChops.difference(got, expected.convert("RGB"))
                metrics = {"mean": sum(ImageStat.Stat(diff).mean) / 3,
                           "max": max(high for low, high in diff.getextrema())}
                results["heic_thumbnail_pixel_difference"] = metrics
                # JPEG encoding amplifies small decoder rounding differences.
                check("HEIC thumbnail matches Pillow within decode tolerance", metrics["mean"] <= 0.5 and metrics["max"] <= 8)
                original = Image.open(io.BytesIO(request("/originals/gradient.heic")[0])).convert("RGB")
                with Image.open(root / "heic-original-reference.jpg") as expected:
                    diff = ImageChops.difference(original, expected.convert("RGB"))
                metrics = {"mean": sum(ImageStat.Stat(diff).mean) / 3,
                           "max": max(high for low, high in diff.getextrema())}
                results["heic_original_pixel_difference"] = metrics
                check("HEIC original matches Pillow within decode tolerance", metrics["mean"] <= 0.5 and metrics["max"] <= 8)
        video = next(i for i in items if i["filename"] == "video.mp4")
        raw, headers = request("/originals/" + quote(video["path"].removeprefix("/app/media/")),
                               headers={"Range": "bytes=0-99"}, status=206)
        check("Original video supports byte ranges", len(raw) == 100 and headers.get("Content-Range", "").startswith("bytes 0-99/"))
        if args.models:
            task("/api/tasks/process_media")
            # Inspect a consistent copy; Windows SQLite must never touch the
            # Linux service's live WAL/shared-memory files on a bind mount.
            command(compose + ["stop", "--timeout", "10"])
            cold_cache = engine_snapshot(models) if args.gpu else {}
            if args.gpu:
                results["engine_cache_before_replacement"] = cold_cache
                check("TensorRT engines are stored in the data mount", bool(cold_cache))
            inspection = root / "database-inspection"
            inspection.mkdir()
            for name in ("omoide.db", "omoide.db-wal"):
                source = data / "database" / name
                if source.exists():
                    shutil.copy2(source, inspection / name)
            vectors = clip_vectors(inspection / "omoide.db")
            if args.gpu:
                command(compose + ["up", "--no-build", "--pull", "never", "--force-recreate", "-d"])
            else:
                command(compose + ["start"])
            ready()
            execution = "GPU" if args.gpu else "CPU fallback" if args.gpu_fallback else "CPU"
            check(execution + " worker writes three normalized CLIP vectors", len(vectors) == 3 and all(
                len(blob) == 512 * 4 and abs(sum(v * v for v in struct.unpack("<512f", blob)) - 1) < 1e-4
                for blob in vectors.values()))
            if args.reference_report:
                reference = json.loads(args.reference_report.read_text(encoding="utf-8"))
                reference_vectors = clip_vectors(Path(reference["root"]) / "database-inspection/omoide.db")
                assert reference_vectors.keys() == vectors.keys(), (reference_vectors.keys(), vectors.keys())
                cosines = {}
                for name, blob in vectors.items():
                    a, b = struct.unpack("<512f", blob), struct.unpack("<512f", reference_vectors[name])
                    cosines[name] = sum(x * y for x, y in zip(a, b)) / (
                        sum(x * x for x in a) * sum(y * y for y in b)) ** 0.5
                results["reference_cosines"] = cosines
                check("CLIP vectors match the reference", min(cosines.values()) >= 0.999)
            hits = api("/api/search/combined?query=colorful%20gradient&limit=30")
            check("Packaged " + execution + " CLIP text inference", "media" in hits)
            boundary = "omoide-docker-smoke"
            upload = (f"--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"gradient.png\"\r\n"
                      "Content-Type: image/png\r\n\r\n").encode() + (media / "gradient.png").read_bytes() + f"\r\n--{boundary}--\r\n".encode()
            with urlopen(Request(base + "/api/search/by-image", data=upload,
                                 headers={"Content-Type": "multipart/form-data; boundary=" + boundary}), timeout=60) as response:
                image_hits = json.load(response)
            check("Packaged " + execution + " CLIP image inference matches itself", image_hits and image_hits[0]["filename"] == "gradient.png")
            if want_gpu:
                logs = command(compose + ["logs", "--no-color"])
                providers = re.findall(r"Loaded ([^\r\n]+?) with providers \[([^\]]+)\]", logs)
                results["loaded_providers"] = providers
                if args.gpu:
                    check("TensorRT and CUDA are active in model sessions", any(
                        "TensorrtExecutionProvider" in p and "CUDAExecutionProvider" in p for _, p in providers))
                    warm_cache = engine_snapshot(models)
                    results["engine_cache_after_replacement"] = warm_cache
                    check("TensorRT engines are reused after container replacement", cold_cache == warm_cache)
                else:
                    check("Missing GPU falls back to CPU", bool(providers) and all(
                        p == "'CPUExecutionProvider'" for _, p in providers))
        api("/api/media/" + str(items[0]["id"]) + "/favorite", method="PATCH", payload={"is_favorite": True})
        check("API writes work")
        command(compose + ["restart"])
        ready()
        check("Database and media survive restart", len(api("/api/media/")["items"]) == 3)
        saved = api("/api/config/")
        saved["general"]["presentation_mode"] = True
        saved["scan"]["auto_scan"] = True
        saved["scan"]["scan_interval_minutes"] = 0
        api("/api/config/", method="POST", payload={"settings": saved})
        command(compose + ["restart"])
        ready()
        check("Presentation mode is injected", 'VITE_API_PRESENTATION_MODE": "true"' in request("/")[0].decode())
        request("/api/tasks/scan", method="POST", status=403)
        request("/api/config/", status=403)
        check("Presentation mode blocks mutations and config")
        photo.save(media / "auto-import.png")
        end = time.monotonic() + 90
        while time.monotonic() < end:
            if len(api("/api/media/")["items"]) == 4:
                break
            time.sleep(1)
        check("Auto-scan still imports in presentation mode", len(api("/api/media/")["items"]) == 4)
        check("Models stay under the mounted data directory", models.is_dir())
        # Docker healthcheck independently confirms the packaged SPA is readable.
        command(["docker", "exec", project, "curl", "--fail", "--silent", "http://127.0.0.1:8123/"])
        check("Runtime healthcheck command succeeds")
    except BaseException as e:
        results["error"] = repr(e)
        raise
    finally:
        try:
            (root / "container.log").write_text(command(compose + ["logs", "--no-color"]), encoding="utf-8")
        finally:
            command(compose + ["down", "--timeout", "10"])
            (root / "report.json").write_text(json.dumps(results, indent=2) + "\n", encoding="utf-8")
            print(f"Report: {root / 'report.json'}", flush=True)


if __name__ == "__main__":
    main()
