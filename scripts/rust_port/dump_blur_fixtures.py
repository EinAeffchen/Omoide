"""The `compute_blur_scores` task (P3-9 reference).

Starts from the processing fixture's scanned database
(`out/processing/scanned.db`: 162 media of `out/processing/library`, no
blur scores) and writes a JPEG thumbnail (Pillow, 360 px wide, q85) at the
`thumbnail_path` of every even media id, so both of `_score_media`'s
sources run: the thumbnail, and the original (JPEG draft decode, PNG,
HEIC, RAW, videos and broken files give -1).

Writes `fixtures/out/blur_scores/` (not `out/blur/`, which holds the
`dump_parity_fixtures.py --sections blur` reference):
- `base.db`, `thumbnails/` (the thumbnails, by `thumbnail_path`)
- `blur.json`: the task row and every media's `laplacian_score`

    .venv/Scripts/python -I -W ignore scripts/rust_port/dump_blur_fixtures.py
"""
from __future__ import annotations

import json
import shutil
import sqlite3
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _isolate import REPO_ROOT, assert_isolated, isolate  # noqa: E402

FIXTURES = REPO_ROOT / "docs" / "rust-port" / "fixtures"
OUT = FIXTURES / "out" / "blur_scores"
SOURCE_DB = FIXTURES / "out" / "processing" / "scanned.db"
LIBRARY = FIXTURES / "out" / "processing" / "library"

CONFIG = {
    "general": {
        "write_location_to_files": False,
        "write_xmp_sidecars": False,
        "update_check_repo": None,
        "media_dirs": [{"path": str(LIBRARY), "read_only": True}],
    },
    "scan": {"auto_scan": False},
    "video": {"auto_convert": "off"},
    "processors": {"prefer_gpu": False},
}


def main() -> None:
    import yaml

    root = isolate()
    profile = root / "profile"
    config_dir = root / "omoide"
    config_dir.mkdir()
    if OUT.exists():
        shutil.rmtree(OUT)
    OUT.mkdir(parents=True)
    profile.mkdir()
    (profile / "config.yaml").write_text(yaml.safe_dump(CONFIG, sort_keys=False), encoding="utf-8")
    (config_dir / "bootstrap.yaml").write_text(
        yaml.safe_dump({"active_profile": str(profile), "profiles": [{"name": "PortFixture", "path": str(profile)}]}),
        encoding="utf-8",
    )

    import asyncio  # noqa: F401  (F79: before app.subprocess_helpers)

    from PIL import Image
    from sqlalchemy import text
    from sqlmodel import Session

    import app.database as db
    from app.config import settings
    from app.models import ProcessingTask
    from app.raw import open_image
    from app.tasks.blur import compute_blur_scores

    assert_isolated(root)
    db_path = Path(settings.general.database_dir) / "omoide.db"
    db_path.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(SOURCE_DB, db_path)
    db.run_migrations()
    db.ensure_vec_tables()
    with db.engine.begin() as con:
        con.execute(text("UPDATE media SET laplacian_score = NULL"))
        media = con.execute(text("SELECT id, path, thumbnail_path FROM media ORDER BY id")).fetchall()

    thumb_dir = Path(settings.general.thumb_dir)
    made = 0
    for media_id, path, thumb in media:
        if media_id % 2 or not thumb:
            continue
        try:
            with open_image(path) as img:
                img = img.convert("RGB")
                img.thumbnail((360, 10_000))
                target = thumb_dir / thumb
                target.parent.mkdir(parents=True, exist_ok=True)
                img.save(target, "JPEG", quality=85)
                (OUT / "thumbnails" / thumb).parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(target, OUT / "thumbnails" / thumb)
                made += 1
        except Exception as exc:  # broken or video: no thumbnail
            print(f"no thumbnail for {media_id}: {type(exc).__name__}")

    db.engine.dispose()
    con = sqlite3.connect(db_path)
    try:
        con.execute("PRAGMA wal_checkpoint(TRUNCATE)")
    finally:
        con.close()
    shutil.copyfile(db_path, OUT / "base.db")

    with Session(db.engine) as s:
        task = ProcessingTask(task_type="compute_blur_scores", total=0, processed=0)
        s.add(task)
        s.commit()
        s.refresh(task)
        task_id = task.id
    compute_blur_scores(task_id)
    with Session(db.engine) as s:
        t = s.get(ProcessingTask, task_id)
        task_row = {"task_type": t.task_type, "status": str(t.status), "total": t.total, "processed": t.processed}
    with db.engine.connect() as con:
        scores = [
            {"id": i, "laplacian_score": v}
            for i, v in con.execute(text("SELECT id, laplacian_score FROM media ORDER BY id"))
        ]
    db.engine.dispose()
    print(f"{made} thumbnails, task {task_row}, {sum(s['laplacian_score'] == -1.0 for s in scores)} unscored")
    (OUT / "blur.json").write_text(
        json.dumps({"config": CONFIG, "task": task_row, "media": scores}, indent=1), encoding="utf-8"
    )


if __name__ == "__main__":
    main()
