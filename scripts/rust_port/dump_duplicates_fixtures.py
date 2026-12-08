"""Duplicate detection with hash generation (P3-9 reference).

Starts from the processing fixture's scanned database
(`out/processing/scanned.db`, 162 media of `out/processing/library`: four
groups of identical image hashes, one of three identical videos, six
videos) and runs `run_duplicate_detection(task_id, threshold=4)`:
- `keep`: some hashes are cleared first (regenerated: images and a video)
  and two pairs ignored; groups are stored.
- `keep_again` (continues `keep`): one media's hash joins it to the big
  group while it is in another group, so the two groups merge.
- `remove`, `blacklist`, `remove_smallest`, `delete`: from the base, each
  handling rule with a keep rule; the library is read-only, so `delete`
  skips every file (no file is ever deleted).
The Rust test (`rust/tools/parity/tests/duplicates.rs`) replays the steps.

Writes `fixtures/out/duplicates/`:
- `base.db`: the starting database
- `duplicates.json`: `config` and per step the settings, SQL ops, the task
  row and the state after it: `media` (`id`, `phash`), `duplicategroup`
  ids, `duplicatemedia`, `blacklist` paths

Runs on a throwaway profile through `_isolate`; reads the fixture library
only.

    .venv/Scripts/python -I -W ignore scripts/rust_port/dump_duplicates_fixtures.py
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
OUT = FIXTURES / "out" / "duplicates"
SOURCE_DB = FIXTURES / "out" / "processing" / "scanned.db"
LIBRARY = FIXTURES / "out" / "processing" / "library"
THRESHOLD = 4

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

KEEP_OPS = [
    "UPDATE media SET phash = NULL WHERE id IN (3, 6, 50, 130)",
    "INSERT INTO duplicateignore (media_id_a, media_id_b, created_at) VALUES "
    "(2, 117, '2024-01-01 00:00:00.000000'), (3, 117, '2024-01-01 00:00:00.000000')",
]

STEPS = [
    {"name": "keep", "fresh": True, "ops": KEEP_OPS, "settings": {}},
    {
        "name": "keep_again",
        "fresh": False,
        "ops": ["UPDATE media SET phash = '859c308f9d998ecd' WHERE id = 156"],
        "settings": {},
    },
    {
        "name": "remove",
        "fresh": True,
        "ops": KEEP_OPS,
        "settings": {"duplicate_auto_handling": "remove", "duplicate_auto_keep_rule": "highest_res"},
    },
    {
        "name": "blacklist",
        "fresh": True,
        "ops": [],
        "settings": {"duplicate_auto_handling": "blacklist", "duplicate_auto_keep_rule": "newest"},
    },
    {
        "name": "remove_smallest",
        "fresh": True,
        "ops": [],
        "settings": {"duplicate_auto_handling": "remove", "duplicate_auto_keep_rule": "smallest"},
    },
    {
        "name": "delete",
        "fresh": True,
        "ops": [],
        "settings": {"duplicate_auto_handling": "delete", "duplicate_auto_keep_rule": "oldest"},
    },
]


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

    from sqlalchemy import text
    from sqlmodel import Session

    import app.database as db
    from app.config import settings
    from app.config.schema import DuplicateHandlingRule, DuplicateKeepRule
    from app.models import ProcessingTask
    from app.tasks.duplicates import run_duplicate_detection

    assert_isolated(root)
    db_path = Path(settings.general.database_dir) / "omoide.db"
    db_path.parent.mkdir(parents=True, exist_ok=True)
    library_files = sorted(p.name for p in LIBRARY.iterdir())

    def use_db(source: Path) -> None:
        db.engine.dispose()
        for suffix in ("", "-wal", "-shm"):
            Path(str(db_path) + suffix).unlink(missing_ok=True)
        shutil.copyfile(source, db_path)
        db.run_migrations()
        db.ensure_vec_tables()

    def checkpoint_copy(target: Path) -> None:
        db.engine.dispose()
        con = sqlite3.connect(db_path)
        try:
            con.execute("PRAGMA wal_checkpoint(TRUNCATE)")
        finally:
            con.close()
        shutil.copyfile(db_path, target)

    def rows(sql: str) -> list[dict]:
        with db.engine.connect() as con:
            result = con.execute(text(sql))
            keys = list(result.keys())
            return [dict(zip(keys, r)) for r in result.fetchall()]

    use_db(SOURCE_DB)
    checkpoint_copy(OUT / "base.db")
    steps = []
    for step in STEPS:
        if step["fresh"]:
            use_db(OUT / "base.db")
        rules = {"duplicate_auto_handling": "keep", "duplicate_auto_keep_rule": "highest_res", **step["settings"]}
        settings.duplicates.duplicate_auto_handling = DuplicateHandlingRule(rules["duplicate_auto_handling"])
        settings.duplicates.duplicate_auto_keep_rule = DuplicateKeepRule(rules["duplicate_auto_keep_rule"])
        with db.engine.begin() as con:
            for sql in step["ops"]:
                con.execute(text(sql))
        with Session(db.engine) as s:
            task = ProcessingTask(task_type="find_duplicates", total=0, processed=0)
            s.add(task)
            s.commit()
            s.refresh(task)
            task_id = task.id
        run_duplicate_detection(task_id, THRESHOLD)
        with Session(db.engine) as s:
            t = s.get(ProcessingTask, task_id)
            task_row = {"task_type": t.task_type, "status": str(t.status), "total": t.total, "processed": t.processed}
        state = {
            "media": rows("SELECT id, phash FROM media ORDER BY id"),
            "duplicategroup": [r["id"] for r in rows("SELECT id FROM duplicategroup ORDER BY id")],
            "duplicatemedia": rows("SELECT group_id, media_id FROM duplicatemedia ORDER BY group_id, media_id"),
            "blacklist": [r["path"] for r in rows("SELECT path FROM blacklist ORDER BY path")],
        }
        print(
            f"{step['name']}: {task_row}, {len(state['media'])} media, {len(state['duplicategroup'])} groups, "
            f"{len(state['duplicatemedia'])} members, {len(state['blacklist'])} blacklisted"
        )
        steps.append({**step, "settings": rules, "task": task_row, "state": state})
    db.engine.dispose()
    assert sorted(p.name for p in LIBRARY.iterdir()) == library_files, "the library changed"
    (OUT / "duplicates.json").write_text(
        json.dumps({"config": CONFIG, "threshold": THRESHOLD, "steps": steps}, indent=1), encoding="utf-8"
    )


if __name__ == "__main__":
    main()
