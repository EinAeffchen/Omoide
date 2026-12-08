"""Face backfills (P3-9 reference, `app/tasks/backfill.py`).

Starts from the processing fixture's faces database (`out/processing/
faces.db`: 1,051 faces, 301 of them in six videos with scenes) and its face
thumbnails (`out/processing/faces/thumbnails`), with the real models
linked in (like `dump_processing_fixtures.py`).

Steps (each from `base.db`):
- `quality`: every fourth face loses `det_score`/`frontality` (two
  batches of 200), one of them its thumbnail path and one points at a
  missing thumbnail; `run_backfill_face_quality` re-rates them from the
  thumbnails.
- `timestamps`: two thirds of the video faces lose their timestamp, one of
  them gets an unusable box (stays NULL) and one video's file is gone
  (skipped); `run_backfill_face_timestamps` re-detects on scene starts.

F130 is patched (the timestamp backfill gives InsightFace BGR frames, as the
faces processor does).

Writes `fixtures/out/backfill/`: `base.db`, `backfill.json` (config, per
step the SQL ops, the task row and the touched faces' values).

    .venv/Scripts/python -I -W ignore scripts/rust_port/dump_backfill_fixtures.py
"""
from __future__ import annotations

import json
import shutil
import sqlite3
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _isolate import REPO_ROOT, _link_dir, assert_isolated, isolate, real_config_dir, unlink_dirs  # noqa: E402

FIXTURES = REPO_ROOT / "docs" / "rust-port" / "fixtures"
OUT = FIXTURES / "out" / "backfill"
PROCESSING = FIXTURES / "out" / "processing"
SOURCE_DB = PROCESSING / "faces.db"
THUMBS = PROCESSING / "faces" / "thumbnails"

VIDEO_FACES = "media_id IN (SELECT id FROM media WHERE duration IS NOT NULL)"
STEPS_IN = [
    {
        "name": "quality",
        "task": "backfill_face_quality",
        "ops": [
            "UPDATE face SET det_score = NULL, frontality = NULL WHERE id % 4 = 0",
            "UPDATE face SET thumbnail_path = NULL WHERE id = (SELECT min(id) FROM face WHERE id % 4 = 0)",
            "UPDATE face SET thumbnail_path = 'faces/none/missing.jpg' "
            "WHERE id = (SELECT min(id) FROM face WHERE id % 4 = 0 AND id > 4)",
        ],
        "select": "SELECT id, det_score, frontality FROM face WHERE id % 4 = 0 ORDER BY id",
    },
    {
        "name": "timestamps",
        "task": "backfill_face_timestamps",
        "ops": [
            f"UPDATE face SET timestamp = NULL WHERE {VIDEO_FACES} AND id % 3 != 0",
            "UPDATE face SET bbox = '[10, 10, 0, 20]' "
            f"WHERE id = (SELECT min(id) FROM face WHERE {VIDEO_FACES} AND timestamp IS NULL)",
            "UPDATE media SET path = path || '.gone' WHERE id = 127",
        ],
        "select": f"SELECT id, timestamp FROM face WHERE {VIDEO_FACES} ORDER BY id",
    },
]


def main() -> None:
    import yaml

    if OUT.exists():
        shutil.rmtree(OUT)
    OUT.mkdir(parents=True)
    src = sqlite3.connect(f"file:{SOURCE_DB}?mode=ro", uri=True)
    dst = sqlite3.connect(OUT / "base.db")
    try:
        src.backup(dst)
    finally:
        src.close()
        dst.close()

    processing = json.loads((PROCESSING / "processing.json").read_text(encoding="utf-8"))
    config = json.loads(json.dumps(processing["base_config"]))
    config["general"]["media_dirs"] = [{"path": str(PROCESSING / "library"), "read_only": True}]
    config["general"]["enable_people"] = True

    root = isolate()
    profile = root / "profile"
    config_dir = root / "omoide"
    config_dir.mkdir()
    profile.mkdir()
    (profile / "config.yaml").write_text(yaml.safe_dump(config, sort_keys=False), encoding="utf-8")
    (config_dir / "bootstrap.yaml").write_text(
        yaml.safe_dump({"active_profile": str(profile), "profiles": [{"name": "PortFixture", "path": str(profile)}]}),
        encoding="utf-8",
    )
    _link_dir(config_dir / "models", real_config_dir() / "models")

    import asyncio  # noqa: F401  (F79: before app.subprocess_helpers)

    from sqlalchemy import text
    from sqlmodel import Session

    import app.database as db
    from app.config import settings
    from app.models import ProcessingTask
    from app.tasks.backfill import run_backfill_face_quality, run_backfill_face_timestamps

    assert_isolated(root)

    # F130 (fixed in Rust): `_extract_frame_rgb` returns RGB, and
    # `run_backfill_face_timestamps` gives it to InsightFace, which expects
    # BGR (the faces processor converts first). Hand it BGR.
    import app.tasks.backfill as backfill_tasks

    python_extract = backfill_tasks._extract_frame_rgb

    def extract_frame_bgr(media_path, timestamp):
        frame = python_extract(media_path, timestamp)
        return None if frame is None else frame[:, :, ::-1].copy()

    backfill_tasks._extract_frame_rgb = extract_frame_bgr

    db_path = Path(settings.general.database_dir) / "omoide.db"
    db_path.parent.mkdir(parents=True, exist_ok=True)
    thumb_dir = Path(settings.general.thumb_dir)
    if thumb_dir.exists():
        shutil.rmtree(thumb_dir)
    shutil.copytree(THUMBS, thumb_dir)
    runners = {
        "backfill_face_quality": run_backfill_face_quality,
        "backfill_face_timestamps": run_backfill_face_timestamps,
    }

    steps = []
    for step in STEPS_IN:
        db.engine.dispose()
        for suffix in ("", "-wal", "-shm"):
            Path(str(db_path) + suffix).unlink(missing_ok=True)
        shutil.copyfile(OUT / "base.db", db_path)
        db.run_migrations()
        db.ensure_vec_tables()
        with db.engine.begin() as con:
            for sql in step["ops"]:
                con.execute(text(sql))
        with Session(db.engine) as s:
            task = ProcessingTask(task_type=step["task"], total=0, processed=0)
            s.add(task)
            s.commit()
            s.refresh(task)
            task_id = task.id
        runners[step["task"]](task_id)
        with Session(db.engine) as s:
            t = s.get(ProcessingTask, task_id)
            task_row = {"task_type": t.task_type, "status": str(t.status), "total": t.total, "processed": t.processed}
        with db.engine.connect() as con:
            result = con.execute(text(step["select"]))
            keys = list(result.keys())
            faces = [dict(zip(keys, r)) for r in result.fetchall()]
        print(f"{step['name']}: {task_row}, {len(faces)} faces")
        steps.append({**step, "task_row": task_row, "faces": faces})
    db.engine.dispose()
    unlink_dirs(root)
    (OUT / "backfill.json").write_text(json.dumps({"config": config, "steps": steps}, indent=1), encoding="utf-8")


if __name__ == "__main__":
    main()
