"""Media processing end to end (P3-6 reference).

Builds a small library from the manifest media, scans it with Python and
runs Python's processing tasks on copies of the scanned database.

Writes `fixtures/out/processing/`:
- `library/`: copies of the manifest media named `<manifest id><suffix>`,
  plus `broken.jpg` (not an image), `truncated.jpg` (half a JPEG) and
  nothing for `missing.jpg` (scanned, then deleted: processing marks it
  missing); `corrupted.jpg` is a JPEG at scan time and junk afterwards
- `config.yaml`: the profile config every run uses (CPU, file writes off)
- `scanned.db`: the database after Python's scan (input of every run)
- `<run>.db` + `<run>/thumbnails/` (scene and face thumbnails written by the
  run) for each run:
  - `core`: `run_media_processing` with exif, blur and embeddings on
    (faces and auto tagging off)
  - `faces`: the same plus faces
  - `full`: everything on (CLIP tagging)
  - `single_exif_force`: `run_single_processor("exif", force=True)` on the
    `core` result
  - `for_media`: `run_processors_for_media(["blur", "embedding_extractor"],
    <5 ids>)` on the `core` result
- `processing.json`: per run the settings changed from the base config, the
  task row, the media ids passed, and the seconds Python took

The port's fixes that change processing results are patched in (PLAN.md
§16.1): F85 (scene detector keeps frame 0 as reference). EXIF values are
not patched: the Rust test checks them against `out/exif/exif.json`'s
`fixed` records instead.

Runs on a throwaway profile through `_isolate` (models dir linked to the
real one); reads only fixture media and writes only into `out/processing/`
and the temp profile.

    .venv/Scripts/python -I -W ignore scripts/rust_port/dump_processing_fixtures.py
"""
from __future__ import annotations

import json
import shutil
import sqlite3
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _isolate import REPO_ROOT, _link_dir, assert_isolated, isolate, real_config_dir, unlink_dirs  # noqa: E402

FIXTURES = REPO_ROOT / "docs" / "rust-port" / "fixtures"
OUT = FIXTURES / "out" / "processing"

BASE_CONFIG = {
    "general": {
        "write_location_to_files": False,
        "write_xmp_sidecars": False,
        "update_check_repo": None,
        "enable_people": True,
    },
    "scan": {
        "auto_scan": False,
        "auto_rotate": False,
        "skip_thumbnails_on_scan": False,
        "file_settle_seconds": 0,
        "auto_cluster_on_scan": False,
    },
    "video": {"auto_convert": "off"},
    "processors": {"prefer_gpu": False},
    "tagging": {"backend": "clip", "learn_from_feedback": False},
}

RUNS = {
    "core": {"processors": {"face_processor_active": False}, "tagging": {"auto_tagging": False}},
    "faces": {"processors": {"face_processor_active": True}, "tagging": {"auto_tagging": False}},
    "full": {"processors": {"face_processor_active": True}, "tagging": {"auto_tagging": True}},
}


def build_library(library: Path) -> None:
    items = json.loads((FIXTURES / "manifest.json").read_text(encoding="utf-8"))["items"]
    library.mkdir(parents=True)
    first_jpeg = None
    for item in items:
        source = Path(item["path"])
        target = library / f"{item['id']}{source.suffix.lower()}"
        shutil.copyfile(source, target)
        if first_jpeg is None and source.suffix.lower() == ".jpg":
            first_jpeg = source
    (library / "broken.jpg").write_bytes(b"this is not an image\n" * 40)
    data = first_jpeg.read_bytes()
    (library / "truncated.jpg").write_bytes(data[: len(data) // 2])
    shutil.copyfile(first_jpeg, library / "missing.jpg")
    shutil.copyfile(first_jpeg, library / "corrupted.jpg")


def main() -> None:
    import yaml

    root = isolate()
    profile = root / "profile"
    config_dir = root / "omoide"
    config_dir.mkdir()
    if OUT.exists():
        shutil.rmtree(OUT)
    library = OUT / "library"
    build_library(library)

    config = json.loads(json.dumps(BASE_CONFIG))
    config["general"]["media_dirs"] = [{"path": str(library), "read_only": True}]
    profile.mkdir()
    (profile / "config.yaml").write_text(yaml.safe_dump(config, sort_keys=False), encoding="utf-8")
    shutil.copyfile(profile / "config.yaml", OUT / "config.yaml")
    (config_dir / "bootstrap.yaml").write_text(
        yaml.safe_dump({"active_profile": str(profile), "profiles": [{"name": "PortFixture", "path": str(profile)}]}),
        encoding="utf-8",
    )
    if (real_config_dir() / "models").is_dir():
        _link_dir(config_dir / "models", real_config_dir() / "models")

    # app.subprocess_helpers replaces subprocess.Popen on Windows (F79):
    # asyncio must be imported first.
    import asyncio  # noqa: F401

    from scenedetect import HistogramDetector
    from sqlmodel import Session

    import app.database as db
    from app import frames
    from app.config import settings
    from app.models import ProcessingTask
    from app.processor_registry import reset_processors
    from app.tasks.media_processing import (
        run_media_processing,
        run_processors_for_media,
        run_single_processor,
    )
    from app.tasks.scan import run_scan
    from dump_video_fixtures import fixed_detector_class

    assert_isolated(root)
    db.run_migrations()
    db.ensure_vec_tables()
    frames.HistogramDetector = fixed_detector_class(HistogramDetector)

    db_path = Path(settings.general.database_dir) / "omoide.db"
    thumb_dir = Path(settings.general.thumb_dir)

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

    def save_db(target: Path) -> None:
        db.engine.dispose()
        con = sqlite3.connect(db_path)
        try:
            con.execute("PRAGMA wal_checkpoint(TRUNCATE)")
        finally:
            con.close()
        shutil.copyfile(db_path, target)

    def load_db(source: Path) -> None:
        db.engine.dispose()
        for suffix in ("-wal", "-shm"):
            Path(str(db_path) + suffix).unlink(missing_ok=True)
        shutil.copyfile(source, db_path)
        if thumb_dir.exists():
            for sub in ("scenes", "faces"):
                shutil.rmtree(thumb_dir / sub, ignore_errors=True)

    def keep_thumbs(run: str) -> None:
        for sub in ("scenes", "faces"):
            if (thumb_dir / sub).exists():
                shutil.copytree(thumb_dir / sub, OUT / run / "thumbnails" / sub)

    def configure(overrides: dict) -> None:
        merged = json.loads(json.dumps(BASE_CONFIG))
        for section, values in overrides.items():
            merged.setdefault(section, {}).update(values)
        for section, values in merged.items():
            for key, value in values.items():
                setattr(getattr(settings, section), key, value)
        reset_processors()

    configure(RUNS["core"])
    scan_id = new_task("scan")
    run_scan(scan_id)
    print("scan:", task_row(scan_id))
    (library / "missing.jpg").unlink()
    (library / "corrupted.jpg").write_bytes(b"overwritten after the scan." * 40)
    save_db(OUT / "scanned.db")

    result = {"runs": {}}

    def finish(run: str, task_id: str, started: float, **extra) -> None:
        seconds = time.perf_counter() - started
        save_db(OUT / f"{run}.db")
        keep_thumbs(run)
        result["runs"][run] = {"task": task_row(task_id), "seconds": round(seconds, 1), **extra}
        print(run, result["runs"][run])

    for run, overrides in RUNS.items():
        load_db(OUT / "scanned.db")
        configure(overrides)
        task_id = new_task("process_media")
        started = time.perf_counter()
        run_media_processing(task_id)
        finish(run, task_id, started, overrides=overrides)

    load_db(OUT / "core.db")
    configure(RUNS["core"])
    task_id = new_task("run_processor")
    started = time.perf_counter()
    run_single_processor(task_id, "exif", force=True)
    finish("single_exif_force", task_id, started, overrides=RUNS["core"], base="core")

    load_db(OUT / "core.db")
    configure(RUNS["core"])
    with Session(db.engine) as s:
        from sqlmodel import select

        from app.models import Media

        ids = [m for m in s.exec(select(Media.id).order_by(Media.id)).all()][:5]
    task_id = new_task("run_processor_for_media")
    started = time.perf_counter()
    run_processors_for_media(task_id, ["blur", "embedding_extractor"], ids)
    finish("for_media", task_id, started, overrides=RUNS["core"], base="core",
           processors=["blur", "embedding_extractor"], media_ids=ids)

    result["base_config"] = BASE_CONFIG
    (OUT / "processing.json").write_text(json.dumps(result, indent=1), encoding="utf-8")
    db.engine.dispose()
    unlink_dirs(root)
    print(f"-> {OUT}")


if __name__ == "__main__":
    main()
