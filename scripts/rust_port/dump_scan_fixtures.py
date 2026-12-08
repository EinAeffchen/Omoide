"""Scan, missing-files cleanup and XMP import end to end (P3-7 reference).

Builds a library from the manifest media plus edge cases, then runs a
sequence of scans and cleanups with Python, changing the library between
them. Every change is a rename, an mtime set or a sidecar write, so the
files keep their creation time (`created_at` of files without an EXIF date)
and the Rust test (`rust/tools/parity/tests/scan.rs`) can replay the same
sequence on the same files.

Writes `fixtures/out/scan/`:
- `library/`: the media dir (`<manifest id><suffix>` plus the extras below)
- `staging/`: files moved into or out of the library by the steps
- `scan.json`:
  - `reset`: the operations that put library and staging into their initial
    state (run before the first step and after the last, by both sides)
  - `config`: the settings of the runs
  - `steps`: per step the operations, the tasks run, and the state after it:
    task rows, task failures, `media` rows (without `inserted_at`; the
    missing time as a flag), `exifdata`, `tag`, `mediataglink`, and the
    SHA-256 of every thumbnail by relative path
  - `python_bugs`: what unpatched Python did where the port fixes a bug

Extras: `broken.jpg` (not an image), `truncated.jpg`, thumbnail-looking
files (`thumbs/`, `cover_thumb.jpg`, skipped), a hidden folder, an
unsupported suffix, `future.jpg` (mtime in 2036: still being written until
a step moves it into the past), XMP sidecars (`<name>.xmp` and `<stem>.xmp`
conventions, rating/title/keywords/GPS/city, changed in a later step), RAW
derivatives by stem (`pair.arw`/`pair.jpg`) and by `DerivedFrom`
(`edit.jpg` → `pair2.cr2`).

The port's fixes are patched in (PLAN.md §16.1): F90/F91 (thumbnail
sizes), F99 (RAW taken date from the RAW file), F114 (cleanup grace period
compared in UTC; unpatched Python raises, recorded in `python_bugs`).

Runs on a throwaway profile through `_isolate`; reads only fixture media
and writes only into `out/scan/` and the temp profile.

    .venv/Scripts/python -I -W ignore scripts/rust_port/dump_scan_fixtures.py
"""
from __future__ import annotations

import hashlib
import json
import os
import shutil
import sqlite3
import sys
from datetime import datetime, timezone
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _isolate import REPO_ROOT, _link_dir, assert_isolated, isolate, real_config_dir  # noqa: E402

FIXTURES = REPO_ROOT / "docs" / "rust-port" / "fixtures"
OUT = FIXTURES / "out" / "scan"

FUTURE_NS = 2_082_758_400 * 10**9  # 2036-01-01
PAST_NS = 1_577_836_800 * 10**9  # 2020-01-01

CONFIG = {
    "general": {
        "write_location_to_files": False,
        "write_xmp_sidecars": False,
        "update_check_repo": None,
        "enable_people": True,
    },
    "scan": {
        "auto_scan": False,
        "auto_rotate": True,
        "skip_thumbnails_on_scan": True,
        "file_settle_seconds": 0,
        "auto_cluster_on_scan": False,
        "auto_clean_on_scan": True,
        "auto_cleanup_without_review": False,
        "auto_cleanup_grace_hours": 72,
    },
    "video": {"auto_convert": "off"},
    "processors": {"prefer_gpu": False},
}

XMP_HEAD = (
    '<x:xmpmeta xmlns:x="adobe:ns:meta/">\n'
    ' <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">\n'
    '  <rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/"'
    ' xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:exif="http://ns.adobe.com/exif/1.0/"'
    ' xmlns:photoshop="http://ns.adobe.com/photoshop/1.0/" xmlns:xmpMM="http://ns.adobe.com/xap/1.0/mm/"'
    ' xmlns:stRef="http://ns.adobe.com/xap/1.0/sType/ResourceRef#"'
)
XMP_TAIL = "  </rdf:Description>\n </rdf:RDF>\n</x:xmpmeta>\n"


def xmp(attrs: str, body: str) -> str:
    return f"{XMP_HEAD} {attrs}>\n{body}{XMP_TAIL}"


def bag(name: str, items: list[str]) -> str:
    lis = "".join(f"<rdf:li>{i}</rdf:li>" for i in items)
    return f"   <{name}><rdf:Bag>{lis}</rdf:Bag></{name}>\n"


TAGGED_V1 = xmp(
    'xmp:Rating="3" exif:GPSLatitude="48,51.4N" exif:GPSLongitude="2,21.0E" photoshop:City="Paris"',
    '   <dc:title><rdf:Alt><rdf:li xml:lang="x-default">Beach</rdf:li></rdf:Alt></dc:title>\n'
    + bag("dc:subject", ["sea", "sun"]),
)
TAGGED_V2 = xmp('xmp:Rating="5" xmp:Label="Red"', bag("dc:subject", ["sea", "holiday"]))
STEMMED = xmp('xmp:Rating="1"', bag("dc:subject", ["stem convention"]))
EDIT = xmp("", '   <xmpMM:DerivedFrom stRef:filePath="pair2.cr2"/>\n')

# Initial state: (relative path, sidecar text or None); every op is
# relative to OUT.
RESET = [
    {"op": "move_if", "from": "staging/gone.jpg", "to": "library/gone.jpg"},
    {"op": "move_if", "from": "staging/old_missing.jpg", "to": "library/old_missing.jpg"},
    {"op": "move_if", "from": "library/sub/late.jpg", "to": "staging/late.jpg"},
    {"op": "utime", "path": "library/future.jpg", "mtime_ns": FUTURE_NS},
    {"op": "write", "path": "library/tagged.jpg.xmp", "text": TAGGED_V1, "mtime_ns": PAST_NS},
    {"op": "write", "path": "library/stemmed.xmp", "text": STEMMED, "mtime_ns": PAST_NS},
    {"op": "write", "path": "library/edit.jpg.xmp", "text": EDIT, "mtime_ns": PAST_NS},
]

STEPS = [
    {"name": "initial", "ops": [], "settings": {}, "tasks": ["scan"]},
    {
        "name": "changed",
        "ops": [
            {"op": "move", "from": "library/gone.jpg", "to": "staging/gone.jpg"},
            {"op": "move", "from": "library/old_missing.jpg", "to": "staging/old_missing.jpg"},
            {"op": "move", "from": "staging/late.jpg", "to": "library/sub/late.jpg"},
            {"op": "utime", "path": "library/future.jpg", "mtime_ns": PAST_NS},
            {"op": "write", "path": "library/tagged.jpg.xmp", "text": TAGGED_V2, "mtime_ns": PAST_NS + 10**9},
        ],
        "settings": {},
        "tasks": ["clean_missing_files", "scan"],
    },
    {
        "name": "recovered",
        "ops": [{"op": "move", "from": "staging/gone.jpg", "to": "library/gone.jpg"}],
        "settings": {},
        "tasks": ["scan"],
    },
    {
        "name": "grace",
        "ops": [
            {"op": "move", "from": "library/gone.jpg", "to": "staging/gone.jpg"},
            {"op": "sql", "sql": "UPDATE media SET missing_since = '2020-01-01 00:00:00.000000' "
                                 "WHERE filename = 'old_missing.jpg'"},
        ],
        "settings": {"auto_cleanup_without_review": True, "auto_cleanup_grace_hours": 1},
        "tasks": ["clean_missing_files"],
    },
    {
        "name": "no_grace",
        "ops": [],
        "settings": {"auto_cleanup_without_review": True, "auto_cleanup_grace_hours": 0},
        "tasks": ["clean_missing_files"],
    },
]


def apply_op(op: dict, db_exec=None) -> None:
    kind = op["op"]
    if kind in ("move", "move_if"):
        src, dst = OUT / op["from"], OUT / op["to"]
        if kind == "move_if" and not src.exists():
            return
        dst.parent.mkdir(parents=True, exist_ok=True)
        os.replace(src, dst)
    elif kind == "utime":
        path = OUT / op["path"]
        os.utime(path, ns=(op["mtime_ns"], op["mtime_ns"]))
    elif kind == "write":
        path = OUT / op["path"]
        path.write_bytes(op["text"].encode("utf-8"))
        os.utime(path, ns=(op["mtime_ns"], op["mtime_ns"]))
    elif kind == "sql":
        db_exec(op["sql"])
    else:
        raise ValueError(kind)


def build_library() -> None:
    items = json.loads((FIXTURES / "manifest.json").read_text(encoding="utf-8"))["items"]
    library, staging = OUT / "library", OUT / "staging"
    library.mkdir(parents=True)
    staging.mkdir()
    first: dict[str, Path] = {}
    for item in items:
        source = Path(item["path"])
        suffix = source.suffix.lower()
        shutil.copyfile(source, library / f"{item['id']}{suffix}")
        first.setdefault(suffix, source)
    jpeg = first[".jpg"]
    (library / "broken.jpg").write_bytes(b"this is not an image\n" * 40)
    data = jpeg.read_bytes()
    (library / "truncated.jpg").write_bytes(data[: len(data) // 2])
    for rel in ("gone.jpg", "old_missing.jpg", "future.jpg", "tagged.jpg", "stemmed.jpg",
                "edit.jpg", "pair.jpg", "sub/nested.jpg", "thumbs/skipped.jpg",
                "cover_thumb.jpg", ".hidden/skipped.jpg"):
        (library / rel).parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(jpeg, library / rel)
    shutil.copyfile(jpeg, staging / "late.jpg")
    shutil.copyfile(first[".arw"], library / "pair.arw")
    shutil.copyfile(first[".cr2"], library / "pair2.cr2")
    (library / "notes.txt").write_text("not media\n", encoding="utf-8")


def main() -> None:
    import yaml

    root = isolate()
    profile = root / "profile"
    config_dir = root / "omoide"
    config_dir.mkdir()
    if OUT.exists():
        shutil.rmtree(OUT)
    build_library()
    library = OUT / "library"

    config = json.loads(json.dumps(CONFIG))
    config["general"]["media_dirs"] = [{"path": str(library), "read_only": True}]
    profile.mkdir()
    (profile / "config.yaml").write_text(yaml.safe_dump(config, sort_keys=False), encoding="utf-8")
    (config_dir / "bootstrap.yaml").write_text(
        yaml.safe_dump({"active_profile": str(profile), "profiles": [{"name": "PortFixture", "path": str(profile)}]}),
        encoding="utf-8",
    )
    if (real_config_dir() / "models").is_dir():
        _link_dir(config_dir / "models", real_config_dir() / "models")

    # app.subprocess_helpers replaces subprocess.Popen on Windows (F79):
    # asyncio must be imported first.
    import asyncio  # noqa: F401

    from PIL import Image
    from sqlalchemy import text
    from sqlmodel import Session

    import app.database as db
    from app import media_files, thumbnails
    from app.config import settings
    from app.models import ProcessingTask
    from app.raw import RAW_SUFFIXES
    from app.tasks import maintenance
    from app.tasks.maintenance import clean_missing_files
    from app.tasks.scan import run_scan
    from app.tasks.state import get_task_failures

    assert_isolated(root)
    db.run_migrations()
    db.ensure_vec_tables()
    db_path = Path(settings.general.database_dir) / "omoide.db"
    thumb_dir = Path(settings.general.thumb_dir)

    # F90/F91 (thumbnail sizes), as in dump_thumbnail_fixtures.py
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

    Image.Image.thumbnail = fixed_thumbnail
    thumbnails.run_silent = fixed_run

    # F99: the taken date of a RAW file comes from the RAW file's EXIF.
    original_taken = media_files._exif_taken_date

    def fixed_taken(img, img_path):
        if Path(img_path).suffix.lower() in RAW_SUFFIXES:
            exif = Image.Exif()
            exif.load(Path(img_path).read_bytes())
            img = type("ContainerExif", (), {"getexif": lambda self: exif, "_getexif": lambda self: None})()
        return original_taken(img, img_path)

    media_files._exif_taken_date = fixed_taken

    # F114: compare the grace period in UTC (stored times are naive UTC).
    class NaiveUtc(datetime):
        @classmethod
        def now(cls, tz=None):
            return datetime.now(timezone.utc).replace(tzinfo=None)

    original_datetime = maintenance.datetime

    def db_exec(sql: str) -> None:
        with db.engine.begin() as con:
            con.execute(text(sql))

    def new_task(task_type: str) -> str:
        with Session(db.engine) as s:
            task = ProcessingTask(task_type=task_type, total=0, processed=0)
            s.add(task)
            s.commit()
            s.refresh(task)
            return task.id

    def task_row(task_id: str) -> dict:
        with Session(db.engine) as s:
            t = s.get(ProcessingTask, task_id)
            return {"task_type": t.task_type, "status": str(t.status), "total": t.total, "processed": t.processed}

    def snapshot() -> dict:
        db.engine.dispose()
        con = sqlite3.connect(db_path)
        con.row_factory = sqlite3.Row
        try:
            media = [dict(r) for r in con.execute(
                "SELECT id, path, filename, thumbnail_path, size, duration, width, height, views, created_at, "
                "faces_extracted, embeddings_created, ran_auto_tagging, extracted_scenes, is_favorite, phash, "
                "missing_since IS NOT NULL AS missing, missing_confirmed, laplacian_score, processing_error, "
                "rating, label, title, description, xmp_state, derived_from_id FROM media ORDER BY id")]
            exif = [dict(r) for r in con.execute(
                "SELECT media_id, lat, lon, city, country, location_set_manually, extracted FROM exifdata "
                "ORDER BY id")]
            tags = [dict(r) for r in con.execute("SELECT id, name FROM tag ORDER BY id")]
            links = [dict(r) for r in con.execute(
                "SELECT media_id, tag_id, auto_score, auto_source FROM mediataglink ORDER BY media_id, tag_id")]
        finally:
            con.close()
        thumbs = {}
        if thumb_dir.exists():
            for path in sorted(thumb_dir.rglob("*.jpg")):
                thumbs[path.relative_to(thumb_dir).as_posix()] = hashlib.sha256(path.read_bytes()).hexdigest()
        return {"media": media, "exif": exif, "tags": tags, "links": links, "thumbnails": thumbs}

    def configure(overrides: dict) -> None:
        for key, value in {**CONFIG["scan"], **overrides}.items():
            setattr(settings.scan, key, value)

    for op in RESET:
        apply_op(op)

    python_bugs = {}
    steps_out = []
    for step in STEPS:
        for op in step["ops"]:
            apply_op(op, db_exec)
        configure(step["settings"])
        tasks_out = []
        for task_type in step["tasks"]:
            if task_type == "clean_missing_files" and step["name"] == "grace":
                # Unpatched first, on a copy of the database, to record the bug.
                db.engine.dispose()
                backup = OUT / "before_grace.db"
                shutil.copyfile(db_path, backup)
                task_id = new_task(task_type)
                try:
                    clean_missing_files(task_id)
                    python_bugs["F114"] = {"raised": None, "task": task_row(task_id)}
                except TypeError as exc:
                    python_bugs["F114"] = {"raised": f"TypeError: {exc}"}
                db.engine.dispose()
                for suffix in ("-wal", "-shm"):
                    Path(str(db_path) + suffix).unlink(missing_ok=True)
                shutil.copyfile(backup, db_path)
                backup.unlink()
            task_id = new_task(task_type)
            if task_type == "scan":
                run_scan(task_id)
            else:
                maintenance.datetime = NaiveUtc
                try:
                    clean_missing_files(task_id)
                finally:
                    maintenance.datetime = original_datetime
            failures = [{"path": f.path, "reason": f.reason} for f in get_task_failures(task_id)]
            tasks_out.append({**task_row(task_id), "failures": failures})
        state = snapshot()
        steps_out.append({**step, "tasks_run": tasks_out, **state})
        print(step["name"], [(t["task_type"], t["status"], t["total"], t["processed"], len(t["failures"]))
                             for t in tasks_out], len(state["media"]), "media")

    for op in RESET:
        apply_op(op)

    result = {
        "library": str(library),
        "config": CONFIG,
        "reset": RESET,
        "steps": steps_out,
        "python_bugs": python_bugs,
    }
    (OUT / "scan.json").write_text(json.dumps(result, indent=1, ensure_ascii=False), encoding="utf-8")
    print("python_bugs:", python_bugs)


if __name__ == "__main__":
    main()
