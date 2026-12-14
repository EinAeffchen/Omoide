"""Phase 7 beta/rollback and performance gates on disposable profile copies.

No app imports in this controller. Python runs through contract_python_server,
which calls _isolate before importing the app. Originals are read only; all
database writes, generated previews and benchmark media stay below out/.

  .venv/Scripts/python scripts/rust_port/beta.py --server rust/target/release/omoide-server.exe

Reports contain counts/hashes/timings, not personal media names. Keep the
generated profile copies for inspection. A larger profile can be selected with
--source; the M: drive is always refused, including through path aliases.
"""
from __future__ import annotations

import argparse
from contextlib import closing
import hashlib
import json
import os
from pathlib import Path
import shutil
import socket
import sqlite3
import statistics
import subprocess
import sys
import time
import urllib.error
import urllib.request

import sqlite_vec
import yaml

from _isolate import REPO_ROOT, real_config_dir

def safe_source(path: Path) -> Path:
    def forbidden(value):
        value = str(value).upper()
        if value.startswith(("\\\\?\\", "\\\\.\\")):
            value = value[4:]
        return value.startswith("M:")
    if forbidden(path):
        raise ValueError("The M: profile is forbidden")
    result = path.resolve()
    if forbidden(result):
        raise ValueError("Source resolves to the forbidden M: drive")
    return result


def connect(path: Path):
    c = sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)
    c.enable_load_extension(True)
    sqlite_vec.load(c)
    c.enable_load_extension(False)
    return closing(c)


def snapshot(path: Path, layout=None, rating_override=None):
    result = {}
    with connect(path) as c:
        schema = list(c.execute("SELECT name,sql FROM sqlite_master WHERE type='table'"))
        virtual = {name for name, sql in schema if sql and sql.upper().startswith("CREATE VIRTUAL TABLE")}
        tables = {name for name, _ in schema if not name.startswith("sqlite_") and
                  name not in {"processingtask", "alembic_version"} and
                  not any(name.startswith(v + "_") for v in virtual)}
        if layout:
            assert not set(layout) - tables, "existing tables disappeared"
            tables = set(layout)
        for table in sorted(tables):
            columns = (layout[table]["columns"] if layout and table in layout else
                       [r[1] for r in c.execute(f'PRAGMA table_info("{table}")')])
            # Sort complete encoded rows so row order and vacuums do not matter.
            query = ','.join('"' + col.replace('"', '""') + '"' for col in columns)
            rows = []
            for row in c.execute(f'SELECT {query} FROM "{table}"'):
                values = [v.hex() if isinstance(v, bytes) else v for v in row]
                if table == "media" and rating_override and values[columns.index("id")] == rating_override[0]:
                    values[columns.index("rating")] = rating_override[1]
                rows.append(hashlib.sha256(json.dumps(values, separators=(",", ":"), ensure_ascii=True).encode()).digest())
            digest = hashlib.sha256(b"".join(sorted(rows))).hexdigest()
            result[table] = {"count": len(rows), "sha256": digest, "columns": columns}
        assert c.execute("PRAGMA integrity_check").fetchone()[0] == "ok"
    return result


def copy_profile(source: Path, root: Path, media_dir: Path | None = None):
    profile = root / "profile"
    (profile / "database").mkdir(parents=True)
    config_dir = root / "omoide"
    config_dir.mkdir()
    (root / "static").mkdir()
    (root / "static/index.html").write_text("<!doctype html><title>Isolated beta API fixture</title>", encoding="utf-8")
    cfg = yaml.safe_load((source / "config.yaml").read_text(encoding="utf-8")) or {}
    cfg.setdefault("general", {}).update({
        "data_dir": str(profile), "config_dir": str(config_dir),
        "models_dir": str(root / "models"), "static_dir": str(root / "static"),
        "media_dirs": [{"path": str(media_dir), "read_only": True}] if media_dir else [],
        "write_location_to_files": False, "write_xmp_sidecars": False,
        "update_check_repo": None, "presentation_mode": False,
    })
    cfg.setdefault("scan", {}).update({"auto_scan": False, "file_settle_seconds": 0,
        "auto_cluster_on_scan": False, "auto_clean_on_scan": False})
    cfg.setdefault("processors", {}).update({"image_embedding_processor_active": False,
        "face_processor_active": False, "exif_processor_active": False,
        "blur_processor_active": False, "prefer_gpu": False})
    cfg.setdefault("tagging", {})["auto_tagging"] = False
    cfg.setdefault("video", {})["auto_convert"] = "off"
    (profile / "config.yaml").write_text(yaml.safe_dump(cfg, sort_keys=False), encoding="utf-8")
    (config_dir / "bootstrap.yaml").write_text(yaml.safe_dump({
        "active_profile": str(profile), "profiles": [{"name": "BetaCopy", "path": str(profile)}]
    }), encoding="utf-8")
    if media_dir is None:
        with closing(sqlite3.connect((source / "database/omoide.db").as_uri()+"?mode=ro", uri=True)) as src:
            with closing(sqlite3.connect(profile / "database/omoide.db")) as dest:
                src.backup(dest)
        thumbnails = source / ".omoide/thumbnails"
        if thumbnails.is_dir():
            # Bound disk use for Full profiles. Preserve all stored paths, and
            # copy actual bytes for a representative media/face thumbnail set.
            with closing(sqlite3.connect(profile / "database/omoide.db")) as c:
                for table in ("media", "face"):
                    for (rel,) in c.execute(f"SELECT thumbnail_path FROM {table} WHERE thumbnail_path IS NOT NULL LIMIT 128"):
                        rel = Path(rel)
                        if rel.is_absolute() or ".." in rel.parts:
                            continue
                        src = safe_source(thumbnails / rel)
                        if src.is_file():
                            dest = profile / ".omoide/thumbnails" / rel
                            dest.parent.mkdir(parents=True, exist_ok=True)
                            shutil.copy2(src, dest)
    return profile


def request(base, path, method="GET", body=None):
    data = None if body is None else json.dumps(body).encode()
    req = urllib.request.Request(base + path, data=data, method=method,
        headers={"Content-Type": "application/json", "X-Omoide-Contract-Tasks": "run"})
    with urllib.request.urlopen(req, timeout=120) as response:
        data = response.read()
        return json.loads(data) if data else None


class Server:
    def __init__(self, root, kind, binary):
        self.root, self.kind, self.binary = root, kind, binary

    def __enter__(self):
        with socket.socket() as listener:
            listener.bind(("127.0.0.1", 0))
            port = listener.getsockname()[1]
        self.base = f"http://127.0.0.1:{port}"
        env = {k: v for k, v in os.environ.items() if not k.startswith("OMOIDE_") and
               k not in {"IS_DOCKER", "DATA_DIR", "SQLITE_VEC_PATH", "CUSTOM_TAGS", "DOMAIN"}}
        env.update(APPDATA=str(self.root), XDG_CONFIG_HOME=str(self.root), PYTHONUTF8="1")
        if self.kind == "rust":
            command = [str(self.binary), "--port", str(port), "--contract"]
            ort = REPO_ROOT / "out/tools/onnxruntime-directml-1.24.4/onnxruntime.dll"  # cargo xtask fetch
            if ort.is_file():
                env["ORT_DYLIB_PATH"] = str(ort)
        else:
            command = [sys.executable, "-I", str(REPO_ROOT / "scripts/rust_port/contract_python_server.py"),
                       str(self.root), str(port)]
        self.log = open(self.root / f"{self.kind}-server.log", "ab")
        self.process = subprocess.Popen(command, cwd=REPO_ROOT, env=env, stdout=self.log, stderr=self.log)
        deadline = time.monotonic() + 90
        while time.monotonic() < deadline and self.process.poll() is None:
            try:
                request(self.base, "/api/media/?limit=1")
                return self
            except (OSError, ValueError):
                time.sleep(.1)
        self.__exit__(None, None, None)
        raise RuntimeError(f"{self.kind} did not start; see {self.root}/{self.kind}-server.log")

    def __exit__(self, *args):
        if self.process.poll() is None:
            self.process.terminate()
            try:
                self.process.wait(timeout=15)
            except subprocess.TimeoutExpired:
                self.process.kill()
                self.process.wait()
        self.log.close()


def timed_reads(base, media_id, repetitions):
    result = {}
    paths = ["/api/media/images?limit=50", "/api/person/?limit=50", "/api/tags/",
             f"/api/media/{media_id}", f"/api/media/{media_id}/get-similar?limit=20"]
    for path in paths:
        request(base, path)
        samples = []
        for _ in range(repetitions):
            started = time.perf_counter()
            request(base, path)
            samples.append((time.perf_counter() - started) * 1000)
        result[path] = {"median_ms": statistics.median(samples), "samples_ms": samples}
    return result


def scan(base):
    started = time.perf_counter()
    task = request(base, "/api/tasks/scan", "POST")
    deadline = time.monotonic() + 600
    while time.monotonic() < deadline:
        task = request(base, f"/api/tasks/{task['id']}")
        if task["status"] in {"completed", "failed", "cancelled"}:
            assert task["status"] == "completed", task
            return {"seconds": time.perf_counter()-started, "total": task["total"],
                    "processed": task["processed"]}
        time.sleep(.05)
    raise RuntimeError("scan timed out")


def sample_media(source, dest, count):
    dest.mkdir()
    with connect(source / "database/omoide.db") as c:
        rows = c.execute("SELECT id,path FROM media WHERE duration IS NULL AND processing_error IS NULL ORDER BY id").fetchall()
    selected = []
    stride = max(1, len(rows) // count)
    for media_id, path in rows[::stride]:
        path = safe_source(Path(path))
        if path.suffix.lower() not in {".jpg", ".jpeg", ".png", ".webp"} or not path.is_file():
            continue
        target = dest / f"beta-{media_id}{path.suffix.lower()}"
        shutil.copy2(path, target)
        selected.append(target)
        if len(selected) == count:
            break
    if len(selected) < min(count, 8):
        raise RuntimeError("Not enough accessible real photos for import comparison")
    return selected


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source", type=Path, default=real_config_dir())
    parser.add_argument("--server", type=Path, required=True)
    parser.add_argument("--out", type=Path, default=REPO_ROOT / "out/beta")
    parser.add_argument("--samples", type=int, default=64)
    parser.add_argument("--repetitions", type=int, default=15)
    parser.add_argument("--import-repetitions", type=int, default=3)
    args = parser.parse_args()
    source = safe_source(args.source)
    binary = args.server.resolve(strict=True)
    out = args.out.resolve()
    if not out.is_relative_to((REPO_ROOT / "out").resolve()) or out.exists():
        parser.error("--out must be a fresh directory under workspace out/")
    if args.samples < 8 or args.repetitions < 3 or args.import_repetitions < 1:
        parser.error("use at least 8 samples and 3 repetitions")
    out.mkdir(parents=True)
    report = {"source_media_count": None, "checks": [], "timings": {}, "pending": [
        "Full ML pipeline throughput and native macOS acceptance",
    ], "timestamp_policy": "Preserve existing values; new Rust record times use UTC. Historical Python timezone and per-row writer provenance are unknown (Q6)."}
    def save():
        (out / "report.json").write_text(json.dumps(report, indent=2)+"\n", encoding="utf-8")
    try:
        profiles = {kind: copy_profile(source, out / kind) for kind in ("rust", "python")}
        before = snapshot(profiles["rust"] / "database/omoide.db")
        report["source_media_count"] = before["media"]["count"]
        report["baseline"] = before
        save()
        with connect(profiles["rust"] / "database/omoide.db") as c:
            media_id, favorite, rating = c.execute("SELECT id,is_favorite,rating FROM media WHERE id IN (SELECT media_id FROM media_embeddings) AND missing_since IS NULL AND processing_error IS NULL ORDER BY id LIMIT 1").fetchone()
        for kind in ("python", "rust"):
            print(f"Starting {kind} real-profile copy", flush=True)
            with Server(out / kind, kind, binary) as server:
                report["timings"][kind] = timed_reads(server.base, media_id, args.repetitions)
                after = snapshot(profiles[kind] / "database/omoide.db", before)
                assert after == before, f"{kind} changed existing processed data"
                report["checks"].append(f"{kind}: every tracked row/vector unchanged after startup and reads")
                if kind == "rust":
                    request(server.base, f"/api/media/{media_id}/favorite", "PATCH", {"is_favorite": not favorite})
                    album = request(server.base, "/api/albums", "POST", {"name": "Phase 7 rollback verification"})
                    request(server.base, f"/api/albums/{album['id']}/media", "POST", {"media_ids": [media_id]})
            save()
        print("Checking Python rollback on Rust-written database", flush=True)
        with Server(out / "rust", "python", binary) as server:
            detail = request(server.base, f"/api/media/{media_id}")
            assert detail["media"]["is_favorite"] == (not favorite)
            albums = request(server.base, "/api/albums")
            assert any(a["id"] == album["id"] and a["media_count"] == 1 for a in albums)
            request(server.base, f"/api/media/{media_id}/favorite", "PATCH", {"is_favorite": bool(favorite)})
            request(server.base, f"/api/albums/{album['id']}", "PATCH", {"description": "Python rollback write"})
        with Server(out / "rust", "rust", binary) as server:
            assert request(server.base, f"/api/media/{media_id}")["media"]["is_favorite"] == bool(favorite)
            assert any(a["id"] == album["id"] and a["description"] == "Python rollback write"
                       for a in request(server.base, "/api/albums"))
        after = snapshot(profiles["rust"] / "database/omoide.db", before)
        # Favorite's documented behavior updates rating as well. Compare to the
        # expected row, rather than mistaking that intentional test write for
        # spontaneous data loss. Every other stored field stays byte-identical.
        expected = snapshot(profiles["python"] / "database/omoide.db", before,
                            (media_id, max(1, rating or 0) if favorite else 0))
        for table in before:
            if table not in {"album", "albummedialink"}:
                assert after[table] == expected[table], f"rollback changed {table}"
        report["checks"].append("Rust -> Python -> Rust persisted favorite/album/link reads and writes; embeddings unchanged")
        save()
        print("Copying real sample photos for matched import benchmark", flush=True)
        samples = sample_media(source, out / "sample-media", args.samples)
        report["import"] = {}
        for kind in ("python", "rust"):
            root = out / f"import-{kind}"
            profile = copy_profile(source, root, out / "sample-media")
            print(f"Benchmarking {kind} scan ({len(samples)} actual photos)", flush=True)
            with Server(root, kind, binary) as server:
                result = scan(server.base)
                assert result["processed"] == len(samples), result
                result["items_per_second"] = len(samples) / result["seconds"]
                result["runs_seconds"] = [result["seconds"]]
                report["import"][kind] = result
            save()
        for repeat in range(1, args.import_repetitions):
            for kind in (("rust", "python") if repeat % 2 else ("python", "rust")):
                root = out / f"import-{kind}-{repeat}"
                copy_profile(source, root, out / "sample-media")
                with Server(root, kind, binary) as server:
                    result = scan(server.base)
                    assert result["processed"] == len(samples), result
                    report["import"][kind]["runs_seconds"].append(result["seconds"])
            save()
        for value in report["import"].values():
            value["seconds"] = statistics.median(value["runs_seconds"])
            value["items_per_second"] = len(samples) / value["seconds"]
        report["api_speedup"] = {path: report["timings"]["python"][path]["median_ms"] /
            report["timings"]["rust"][path]["median_ms"] for path in report["timings"]["rust"]}
        report["import_speedup"] = report["import"]["python"]["seconds"] / report["import"]["rust"]["seconds"]
        report["import_throughput_gate"] = report["import_speedup"] >= 1
        report["status"] = "passed" if report["import_throughput_gate"] else "performance_gate_failed"
        save()
        print(json.dumps({key: report[key] for key in ("status", "source_media_count", "checks", "api_speedup", "import_speedup", "pending")}, indent=2))
        return 0 if report["import_throughput_gate"] else 1
    except Exception as error:
        report["status"] = "failed"
        report["error"] = str(error)
        save()
        raise


if __name__ == "__main__":
    raise SystemExit(main())
