"""`geocode_places` and `build_events` (P3-9 reference, `app/tasks/organize.py`).

Starts from the processing fixture's scanned database
(`out/processing/scanned.db`, 162 media, no EXIF rows) and adds synthetic
EXIF rows and capture times by SQL ops (deterministic, `random.Random(7)`):
- `geocode_batches` (fresh): 1,000 EXIF rows (several per media) with
  coordinates all over the globe (poles, antimeridian, 0/0), some without
  coordinates, some with a city already; more than two 500-row batches.
- `geocode` (fresh): one EXIF row per media (some none, some without
  coordinates, some with a preset city), clustered near a few cities.
- `events` (continues `geocode`): capture times with small gaps, big gaps
  and gaps of exactly 6 h and 6 h + 1 µs, some stored without
  microseconds; some media missing; default settings.
- `events_renamed` (continues): some events renamed (one custom with no
  title), some media moved in time, rebuilt with the titles carried over.
- `events_plain` (continues): `preserve_renamed_on_rebuild` off, gap
  2.5 h, at least 1 media per event.
The Rust test (`rust/tools/parity/tests/organize.rs`) replays the steps.

Writes `fixtures/out/organize/`:
- `base.db`: the starting database
- `organize.json`: `config` and per step the task type, `events` settings,
  SQL ops, the task row and the state after it (`exifdata` id/city/country,
  `event` rows, `eventmedialink`)

    .venv/Scripts/python -I -W ignore scripts/rust_port/dump_organize_fixtures.py
"""
from __future__ import annotations

import json
import random
import shutil
import sqlite3
import sys
from datetime import datetime, timedelta
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _isolate import REPO_ROOT, assert_isolated, isolate  # noqa: E402

FIXTURES = REPO_ROOT / "docs" / "rust-port" / "fixtures"
OUT = FIXTURES / "out" / "organize"
SOURCE_DB = FIXTURES / "out" / "processing" / "scanned.db"
LIBRARY = FIXTURES / "out" / "processing" / "library"
MEDIA = range(1, 163)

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
DEFAULT_EVENTS = {"event_gap_hours": 6.0, "event_min_media": 3, "preserve_renamed_on_rebuild": True}
EDGE_COORDS = [(0.0, 0.0), (89.99, 179.99), (-89.99, -179.99), (35.0, 179.95), (35.0, -179.95), (-33.86, 151.2)]
HOMES = [(52.52, 13.40), (48.85, 2.35), (40.71, -74.0), (35.68, 139.69)]


def sql_str(v: str | None) -> str:
    return "NULL" if v is None else "'" + v.replace("'", "''") + "'"


def exif_insert(media_id: int, lat: float | None, lon: float | None, city: str | None = None, cc: str | None = None) -> str:
    coord = lambda v: "NULL" if v is None else repr(v)  # noqa: E731
    return (
        "INSERT INTO exifdata (media_id, lat, lon, city, country, location_set_manually, extracted) "
        f"VALUES ({media_id}, {coord(lat)}, {coord(lon)}, {sql_str(city)}, {sql_str(cc)}, 0, 1)"
    )


def batch_ops(rng: random.Random) -> list[str]:
    ops = [exif_insert(1 + i % 162, lat, lon) for i, (lat, lon) in enumerate(EDGE_COORDS)]
    for i in range(len(ops), 1000):
        media_id = 1 + i % 162
        if i % 17 == 0:
            ops.append(exif_insert(media_id, None, None))
        elif i % 19 == 0:
            ops.append(exif_insert(media_id, rng.uniform(-60, 70), None))
        elif i % 23 == 0:
            ops.append(exif_insert(media_id, rng.uniform(-60, 70), rng.uniform(-180, 180), "Preset", "ZZ"))
        else:
            ops.append(exif_insert(media_id, rng.uniform(-90, 90), rng.uniform(-180, 180)))
    return ops


def single_ops(rng: random.Random) -> list[str]:
    ops = []
    for media_id in MEDIA:
        if media_id % 9 == 0:
            continue
        if media_id % 9 == 1:
            ops.append(exif_insert(media_id, None, None))
        elif media_id % 13 == 0:
            ops.append(exif_insert(media_id, 10.0, 10.0, "Preset", "ZZ"))
        else:
            # runs of media near one home, so events get repeated cities
            lat, lon = HOMES[(media_id // 11) % len(HOMES)]
            ops.append(exif_insert(media_id, lat + rng.uniform(-0.3, 0.3), lon + rng.uniform(-0.3, 0.3)))
    return ops


def stamp(t: datetime, with_micro: bool) -> str:
    if with_micro or t.microsecond:
        return t.strftime("%Y-%m-%d %H:%M:%S.%f")
    return t.strftime("%Y-%m-%d %H:%M:%S")


def time_ops(rng: random.Random) -> list[str]:
    ops = []
    t = datetime(2024, 1, 1, 8, 0, 0)
    for media_id in MEDIA:
        r = rng.random()
        if r < 0.62:
            t += timedelta(minutes=rng.randint(0, 90))
        elif r < 0.85:
            t += timedelta(hours=rng.uniform(7, 60))
        elif r < 0.92:
            t += timedelta(hours=6)
        else:
            t += timedelta(hours=6, microseconds=1)
        if media_id % 5 == 0:
            t = t.replace(microsecond=rng.randint(0, 999_999))
        ops.append(f"UPDATE media SET created_at = '{stamp(t, media_id % 2 == 0)}' WHERE id = {media_id}")
    ops.append("UPDATE media SET missing_since = '2024-06-01 00:00:00.000000' WHERE id % 23 = 0")
    return ops


RENAME_OPS = [
    "UPDATE event SET title = 'Trip ' || id, title_is_custom = 1 WHERE id % 3 = 0",
    "UPDATE event SET title = NULL, title_is_custom = 1 WHERE id = 1",
    "UPDATE event SET title = '', title_is_custom = 1 WHERE id = 2",
    # pull a few media into other clusters and split one cluster
    "UPDATE media SET created_at = (SELECT created_at FROM media WHERE id = 40) WHERE id IN (12, 13, 14)",
    "UPDATE media SET created_at = '2030-01-01 00:00:00.000000' WHERE id IN (60, 61, 62, 63)",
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
    from app.models import ProcessingTask
    from app.tasks.organize import run_build_events, run_geocode_places

    assert_isolated(root)
    db_path = Path(settings.general.database_dir) / "omoide.db"
    db_path.parent.mkdir(parents=True, exist_ok=True)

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

    rng = random.Random(7)
    steps_in = [
        {"name": "geocode_batches", "task": "geocode_places", "fresh": True, "ops": batch_ops(rng), "events": {}},
        {"name": "geocode", "task": "geocode_places", "fresh": True, "ops": single_ops(rng), "events": {}},
        {"name": "events", "task": "build_events", "fresh": False, "ops": time_ops(rng), "events": {}},
        {"name": "events_renamed", "task": "build_events", "fresh": False, "ops": RENAME_OPS, "events": {}},
        {
            "name": "events_plain",
            "task": "build_events",
            "fresh": False,
            "ops": [],
            "events": {"event_gap_hours": 2.5, "event_min_media": 1, "preserve_renamed_on_rebuild": False},
        },
    ]
    runners = {"geocode_places": run_geocode_places, "build_events": run_build_events}

    use_db(SOURCE_DB)
    checkpoint_copy(OUT / "base.db")
    steps = []
    for step in steps_in:
        if step["fresh"]:
            use_db(OUT / "base.db")
        events_cfg = {**DEFAULT_EVENTS, **step["events"]}
        for key, value in events_cfg.items():
            setattr(settings.events, key, value)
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
        state = {
            "exifdata": rows("SELECT id, city, country FROM exifdata ORDER BY id"),
            "event": rows(
                "SELECT id, title, title_is_custom, start_at, end_at, media_count, cover_media_id FROM event ORDER BY id"
            ),
            "eventmedialink": rows("SELECT event_id, media_id FROM eventmedialink ORDER BY event_id, media_id"),
        }
        print(
            f"{step['name']}: {task_row}, {sum(r['city'] is not None for r in state['exifdata'])} places, "
            f"{len(state['event'])} events ({sum(r['title_is_custom'] for r in state['event'])} custom), "
            f"{len(state['eventmedialink'])} links"
        )
        steps.append({**step, "events": events_cfg, "task_row": task_row, "state": state})
    db.engine.dispose()
    (OUT / "organize.json").write_text(json.dumps({"config": CONFIG, "steps": steps}, indent=1), encoding="utf-8")


if __name__ == "__main__":
    main()
