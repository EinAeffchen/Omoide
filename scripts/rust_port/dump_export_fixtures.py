"""Person media export (P3-9 reference, `app/tasks/export.py`).

Builds a small library in `fixtures/out/export/library/` (five photos
copied from the processing library) and a seed destination folder
(`dest_seed/`: a different `real_568.jpg` and `syn_blurred.jpg`). The base
database is the processing fixture's `faces.db` (faces without persons)
plus, by SQL ops: person 1 owning the faces of three media and manual links
to more (one also has a face: exported once), one media whose file is
gone, one stored with a relative path (found through the media
directory), one already in the destination folder; person 2 has nothing.

Steps (each from `base.db` and a fresh copy of `dest_seed/`):
- `copy`: person 1, `copy` (a name collision gives `real_568 (1).jpg`).
- `move_readonly`: `move` with the library read-only (every move refused).
- `move`: `move` on a writable copy of the library (paths updated).
- `empty`: person 2.

Library and destination paths are written as `{LIB}` and `{DEST}`; each
side substitutes its own directories.

Writes `fixtures/out/export/`: `library/`, `dest_seed/`, `base.db`,
`export.json` (per step: the task row, failures as `(filename, reason)`,
the destination and library listings (name, size) and the person's media
rows).

    .venv/Scripts/python -I -W ignore scripts/rust_port/dump_export_fixtures.py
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
OUT = FIXTURES / "out" / "export"
PROCESSING = FIXTURES / "out" / "processing"
SOURCE_DB = PROCESSING / "faces.db"
PHOTOS = {19: "real_1175.jpg", 90: "real_568.jpg", 94: "real_596.jpg", 109: "real_783.jpg", 122: "real_921.jpg"}
MEDIA_IDS = [19, 90, 94, 109, 117, 122, 128]

OPS = [
    "INSERT INTO person (id, name, views, is_favorite, appearance_count) VALUES (1, 'P1', 0, 0, 0), (2, 'P2', 0, 0, 0)",
    "UPDATE face SET person_id = 1 WHERE media_id IN (19, 90, 94)",
    "INSERT INTO personmedialink (person_id, media_id, created_at) VALUES "
    "(1, 19, '2024-01-01 00:00:00.000000'), (1, 109, '2024-01-01 00:00:00.000000'), "
    "(1, 117, '2024-01-01 00:00:00.000000'), (1, 122, '2024-01-01 00:00:00.000000'), "
    "(1, 128, '2024-01-01 00:00:00.000000')",
    *[f"UPDATE media SET path = '{{LIB}}\\{name}' WHERE id = {mid}" for mid, name in PHOTOS.items() if mid != 122],
    "UPDATE media SET path = 'real_921.jpg' WHERE id = 122",
    "UPDATE media SET path = '{LIB}\\gone.jpg', filename = 'gone.jpg' WHERE id = 117",
    "UPDATE media SET path = '{DEST}\\syn_blurred.jpg' WHERE id = 128",
]
STEPS_IN = [
    {"name": "copy", "person": 1, "mode": "copy", "writable": False},
    {"name": "move_readonly", "person": 1, "mode": "move", "writable": False},
    {"name": "move", "person": 1, "mode": "move", "writable": True},
    {"name": "empty", "person": 2, "mode": "copy", "writable": False},
]
CONFIG = {
    "general": {
        "write_location_to_files": False,
        "write_xmp_sidecars": False,
        "update_check_repo": None,
        "media_dirs": [{"path": "{LIB}", "read_only": True}],
    },
    "scan": {"auto_scan": False},
    "video": {"auto_convert": "off"},
    "processors": {"prefer_gpu": False},
}


def listing(folder: Path) -> list:
    return [[p.name, p.stat().st_size] for p in sorted(folder.iterdir(), key=lambda p: p.name)] if folder.exists() else []


def main() -> None:
    import yaml

    if OUT.exists():
        shutil.rmtree(OUT)
    (OUT / "library").mkdir(parents=True)
    (OUT / "dest_seed").mkdir()
    for name in PHOTOS.values():
        shutil.copy2(PROCESSING / "library" / name, OUT / "library" / name)
    shutil.copy2(PROCESSING / "library" / "real_1004.jpg", OUT / "dest_seed" / "real_568.jpg")
    shutil.copy2(PROCESSING / "library" / "syn_blurred.jpg", OUT / "dest_seed" / "syn_blurred.jpg")
    src = sqlite3.connect(f"file:{SOURCE_DB}?mode=ro", uri=True)
    dst = sqlite3.connect(OUT / "base.db")
    try:
        src.backup(dst)
    finally:
        src.close()
        dst.close()

    root = isolate()
    profile = root / "profile"
    config_dir = root / "omoide"
    config_dir.mkdir()
    profile.mkdir()
    (profile / "config.yaml").write_text(yaml.safe_dump({**CONFIG, "general": {**CONFIG["general"], "media_dirs": []}}, sort_keys=False), encoding="utf-8")
    (config_dir / "bootstrap.yaml").write_text(
        yaml.safe_dump({"active_profile": str(profile), "profiles": [{"name": "PortFixture", "path": str(profile)}]}),
        encoding="utf-8",
    )

    import asyncio  # noqa: F401  (F79: before app.subprocess_helpers)

    from sqlalchemy import text
    from sqlmodel import Session

    import app.database as db
    from app.config import settings
    from app.config.schema import MediaDirectory
    from app.models import ProcessingTask
    from app.tasks.export import run_person_media_export
    from app.tasks.state import get_task_failures

    assert_isolated(root)
    db_path = Path(settings.general.database_dir) / "omoide.db"
    db_path.parent.mkdir(parents=True, exist_ok=True)
    work = root / "work"

    steps = []
    for step in STEPS_IN:
        if work.exists():
            shutil.rmtree(work)
        dest = work / "dest"
        shutil.copytree(OUT / "dest_seed", dest)
        lib = OUT / "library"
        if step["writable"]:
            lib = work / "library"
            shutil.copytree(OUT / "library", lib)
        db.engine.dispose()
        for suffix in ("", "-wal", "-shm"):
            Path(str(db_path) + suffix).unlink(missing_ok=True)
        shutil.copyfile(OUT / "base.db", db_path)
        db.run_migrations()
        db.ensure_vec_tables()
        with db.engine.begin() as con:
            for sql in OPS:
                con.execute(text(sql.replace("{LIB}", str(lib)).replace("{DEST}", str(dest))))
        settings.general.media_dirs = [MediaDirectory(path=lib, read_only=not step["writable"])]
        with Session(db.engine) as s:
            task = ProcessingTask(task_type="export_person_media", total=0, processed=0)
            s.add(task)
            s.commit()
            s.refresh(task)
            task_id = task.id
        run_person_media_export(task_id, step["person"], dest.resolve(strict=True), step["mode"])
        with Session(db.engine) as s:
            t = s.get(ProcessingTask, task_id)
            task_row = {"task_type": t.task_type, "status": str(t.status), "total": t.total, "processed": t.processed}

        def unplace(v):
            return v.replace(str(lib), "{LIB}").replace(str(dest), "{DEST}") if isinstance(v, str) else v

        with db.engine.connect() as con:
            media = [
                {"id": i, "path": unplace(p), "filename": f}
                for i, p, f in con.execute(
                    text(f"SELECT id, path, filename FROM media WHERE id IN ({', '.join(map(str, MEDIA_IDS))}) ORDER BY id")
                )
            ]
        state = {
            "failures": [[f.path, unplace(f.reason)] for f in get_task_failures(task_id)],
            "dest": listing(dest),
            "library": listing(lib),
            "media": media,
        }
        print(f"{step['name']}: {task_row}, {len(state['failures'])} failures, dest {[d[0] for d in state['dest']]}")
        for f in state["failures"]:
            print("   ", f)
        steps.append({**step, "task_row": task_row, "state": state})
    db.engine.dispose()
    (OUT / "export.json").write_text(
        json.dumps({"config": CONFIG, "ops": OPS, "steps": steps}, indent=1), encoding="utf-8"
    )


if __name__ == "__main__":
    main()
