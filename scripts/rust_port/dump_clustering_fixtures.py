"""Person clustering, merging, leftover matching and relationships (P3-8).

Library part (always): starts from the faces of the processing fixture
(`out/processing/faces.db`: 1051 faces with embeddings and quality data,
301 of them from videos, no persons yet) and runs `run_person_clustering`
twice per algorithm, HDBSCAN (server build) and Chinese Whispers
(desktop build, `is_binary`):
- `initial`: everything is clustered from scratch.
- `rerun`: every third assigned face is unassigned again; every person is
  named, gets a manual media link, tags and a timeline event and an
  `appearance_count` of 0, and relationships with an old `updated_at` are
  added. The second run creates new persons from the unassigned faces;
  they win the merges with the existing ones (which move their rows to
  them), and the rest is matched.
The Rust test (`rust/tools/parity/tests/clustering.rs`) replays the same
steps from the same `base.db` and compares the state after each.

Full part (`--full`): a **copy** of the Full profile's database (read
with the SQLite backup API from a read-only connection, never written)
gets all faces unassigned and its persons removed; the faces' former named
persons become the labels. Python clusters a copy of that base and
`score_identification.py` scores it; the Rust test does the same on its
own copy. The copies live in `%TEMP%/omoide-port-full/`, outside the repo.

Writes `fixtures/out/clustering/`:
- `base.db`: the starting database of the library part
- `clustering.json`: `config`, and per algorithm the steps with their SQL
  ops, the task row and the state after the run: `person`, `face`
  assignments, the `face_embeddings` mirror, `person_embeddings`
  (`person_id`, vector), `person_relationship` (`updated_at` as a flag),
  `personmedialink`, `persontaglink`, `timelineevent`
- `full.json` (with `--full`): paths of the base copy and the labels,
  Python's score and time

The port's fix is patched in (PLAN.md §16.1): F121, the leftover matching
pass recalculates the matched persons' `appearance_count`. hdbscan sorts its
spanning tree stably, as the port does (F362: numpy's default order for
equal weights depends on the CPU).

    .venv/Scripts/python -I -W ignore scripts/rust_port/dump_clustering_fixtures.py [--full]
"""
from __future__ import annotations

import argparse
import json
import shutil
import sqlite3
import struct
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _isolate import REPO_ROOT, assert_isolated, isolate, stable_hdbscan_mst_sort  # noqa: E402

FIXTURES = REPO_ROOT / "docs" / "rust-port" / "fixtures"
OUT = FIXTURES / "out" / "clustering"
SOURCE_DB = FIXTURES / "out" / "processing" / "faces.db"
FULL_SOURCE = Path("E:/Full/database/omoide.db")
FULL_DIR = Path(tempfile.gettempdir()) / "omoide-port-full"

CONFIG = {
    "general": {
        "write_location_to_files": False,
        "write_xmp_sidecars": False,
        "update_check_repo": None,
        "enable_people": True,
    },
    "scan": {"auto_scan": False, "auto_cluster_on_scan": False},
    "video": {"auto_convert": "off"},
    "processors": {"prefer_gpu": False},
    "face_recognition": {"preset": "loose"},
}

RERUN_OPS = [
    "UPDATE face SET person_id = NULL WHERE person_id IS NOT NULL AND id % 3 = 0",
    "UPDATE face_embeddings SET person_id = -1 WHERE face_id IN (SELECT id FROM face WHERE person_id IS NULL)",
    # Existing persons lose every merge (count 0), so their name, favorite
    # flag, tags, media links, events and relationships move to the new ones.
    "UPDATE person SET name = 'P' || id, is_favorite = id % 2, appearance_count = 0",
    "INSERT INTO personmedialink (person_id, media_id, created_at) "
    "SELECT person_id, MIN(media_id), '2024-01-01 00:00:00.000000' FROM face "
    "WHERE person_id IS NOT NULL GROUP BY person_id",
    "INSERT INTO tag (name) VALUES ('family'), ('friends')",
    "INSERT INTO persontaglink (person_id, tag_id) "
    "SELECT p.id, t.id FROM person p, tag t WHERE t.name = 'family' OR (t.name = 'friends' AND p.id % 2 = 0)",
    "INSERT INTO timelineevent (title, event_date, person_id) SELECT 'Birthday', '2000-05-01', id FROM person",
    "INSERT OR REPLACE INTO person_relationship (person_a_id, person_b_id, coappearance_count, last_media_id, updated_at) "
    "SELECT a.id, b.id, 7, NULL, '2001-01-01 00:00:00.000000' FROM person a, person b "
    "WHERE a.id < b.id ORDER BY a.id, b.id LIMIT 5",
]

STEPS = [
    {"name": "initial", "ops": []},
    {"name": "rerun", "ops": RERUN_OPS},
]


def vector(blob: bytes) -> list[float]:
    return [float(x) for x in struct.unpack(f"<{len(blob) // 4}f", blob)]


def snapshot(engine) -> dict:
    from sqlalchemy import text

    def rows(sql: str) -> list[dict]:
        with engine.connect() as con:
            result = con.execute(text(sql))
            keys = list(result.keys())
            return [dict(zip(keys, r)) for r in result.fetchall()]

    person = rows(
        "SELECT id, name, age, gender, views, is_favorite, profile_face_id, appearance_count FROM person ORDER BY id"
    )
    faces = rows("SELECT id, person_id FROM face ORDER BY id")
    mirror = rows("SELECT face_id, person_id FROM face_embeddings ORDER BY face_id")
    embeddings = [
        {"person_id": r["person_id"], "embedding": vector(r["embedding"])}
        for r in rows("SELECT person_id, embedding FROM person_embeddings ORDER BY person_id")
    ]
    rels = rows(
        "SELECT person_a_id, person_b_id, coappearance_count, last_media_id, updated_at IS NOT NULL AS has_updated_at "
        "FROM person_relationship ORDER BY person_a_id, person_b_id"
    )
    links = rows("SELECT person_id, media_id FROM personmedialink ORDER BY person_id, media_id")
    tags = rows("SELECT person_id, tag_id FROM persontaglink ORDER BY person_id, tag_id")
    events = rows("SELECT id, title, person_id FROM timelineevent ORDER BY id")
    return {
        "person": person,
        "face": faces,
        "face_embeddings": mirror,
        "person_embeddings": embeddings,
        "person_relationship": rels,
        "personmedialink": links,
        "persontaglink": tags,
        "timelineevent": events,
    }


def backup_full(target: Path) -> None:
    """Copies the Full database through SQLite's backup API from a
    read-only connection (the source is never written)."""
    src = sqlite3.connect(f"file:{FULL_SOURCE.as_posix()}?mode=ro", uri=True)
    dst = sqlite3.connect(target)
    try:
        src.backup(dst)
    finally:
        dst.close()
        src.close()


def main() -> None:
    import yaml

    ap = argparse.ArgumentParser()
    ap.add_argument("--full", action="store_true")
    args = ap.parse_args()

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
    from app.persons import recalculate_person_appearance_counts
    from app.tasks import face_matching
    from app.tasks.person_clustering import run_person_clustering

    assert_isolated(root)
    stable_hdbscan_mst_sort()
    db_path = Path(settings.general.database_dir) / "omoide.db"
    db_path.parent.mkdir(parents=True, exist_ok=True)

    # F121: the matched persons' appearance counts are recalculated.
    original_bulk = face_matching._bulk_assign_faces_to_persons

    def fixed_bulk(session, assignments, **kwargs):
        original_bulk(session, assignments, **kwargs)
        recalculate_person_appearance_counts(session, set(assignments.values()))

    face_matching._bulk_assign_faces_to_persons = fixed_bulk

    def use_db(source: Path) -> None:
        db.engine.dispose()
        for suffix in ("", "-wal", "-shm"):
            Path(str(db_path) + suffix).unlink(missing_ok=True)
        shutil.copyfile(source, db_path)
        db.run_migrations()
        db.ensure_vec_tables()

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

    def exec_sql(sql: str) -> None:
        with db.engine.begin() as con:
            con.execute(text(sql))

    def checkpoint_copy(target: Path) -> None:
        db.engine.dispose()
        con = sqlite3.connect(db_path)
        try:
            con.execute("PRAGMA wal_checkpoint(TRUNCATE)")
        finally:
            con.close()
        shutil.copyfile(db_path, target)

    # Library part: base.db is the processing fixture after migrations,
    # without faces whose embedding repeats an earlier face's exactly (the
    # library holds copies of the same videos): sklearn's k-NN orders such
    # ties by numpy's unstable SIMD sorts, which the port cannot reproduce
    # (F122), and the comparison here is about everything after the labels.
    use_db(SOURCE_DB)
    with db.engine.connect() as con:
        seen: dict[bytes, int] = {}
        duplicates = []
        for face_id, blob in con.execute(text("SELECT face_id, embedding FROM face_embeddings ORDER BY face_id")):
            if bytes(blob) in seen:
                duplicates.append(int(face_id))
            else:
                seen[bytes(blob)] = int(face_id)
    for face_id in duplicates:
        exec_sql(f"DELETE FROM face_embeddings WHERE face_id = {face_id}")
        exec_sql(f"DELETE FROM face WHERE id = {face_id}")
    print(f"removed {len(duplicates)} faces with duplicate embeddings")
    checkpoint_copy(OUT / "base.db")
    result = {"config": CONFIG, "algorithms": {}, "removed_duplicates": len(duplicates)}
    for algorithm, is_binary in (("hdbscan", False), ("cw", True)):
        use_db(OUT / "base.db")
        settings.general.is_binary = is_binary
        steps = []
        for step in STEPS:
            for sql in step["ops"]:
                exec_sql(sql)
            task_id = new_task("cluster_persons")
            started = time.perf_counter()
            run_person_clustering(task_id)
            elapsed = time.perf_counter() - started
            state = snapshot(db.engine)
            assigned = sum(f["person_id"] is not None for f in state["face"])
            print(
                f"{algorithm}/{step['name']}: {len(state['person'])} persons, {assigned} faces assigned, "
                f"{len(state['person_relationship'])} relationships, {elapsed:.1f}s"
            )
            steps.append({**step, "task": task_row(task_id), "seconds": elapsed, "state": state})
        result["algorithms"][algorithm] = {"is_binary": is_binary, "steps": steps}
    db.engine.dispose()
    (OUT / "clustering.json").write_text(json.dumps(result), encoding="utf-8")

    if args.full:
        run_full(use_db, exec_sql, new_task, task_row, checkpoint_copy, settings, run_person_clustering, db)


def run_full(use_db, exec_sql, new_task, task_row, checkpoint_copy, settings, run_person_clustering, db) -> None:
    FULL_DIR.mkdir(exist_ok=True)
    raw = FULL_DIR / "full_raw.db"
    base = FULL_DIR / "full_base.db"
    labels_path = FULL_DIR / "labels.json"
    print("copying the Full database (backup API, read-only source)...")
    backup_full(raw)
    con = sqlite3.connect(raw)
    try:
        labels = {
            str(face_id): str(person_id)
            for face_id, person_id in con.execute(
                "SELECT f.id, f.person_id FROM face f JOIN person p ON p.id = f.person_id "
                "WHERE p.name IS NOT NULL AND TRIM(p.name) != ''"
            )
        }
    finally:
        con.close()
    labels_path.write_text(json.dumps(labels), encoding="utf-8")
    use_db(raw)
    for sql in (
        "UPDATE face SET person_id = NULL",
        "UPDATE face_embeddings SET person_id = -1",
        "DELETE FROM person_embeddings",
        "DELETE FROM person_relationship",
        "DELETE FROM personmedialink",
        "DELETE FROM persontaglink",
        "DELETE FROM timelineevent",
        "DELETE FROM person",
        "DELETE FROM processingtask",
    ):
        exec_sql(sql)
    checkpoint_copy(base)
    raw.unlink()

    out = {"base": str(base), "labels": str(labels_path), "python": {}}
    for algorithm, is_binary in (("cw", True), ("hdbscan", False)):
        use_db(base)
        settings.general.is_binary = is_binary
        task_id = new_task("cluster_persons")
        started = time.perf_counter()
        run_person_clustering(task_id)
        elapsed = time.perf_counter() - started
        task = task_row(task_id)
        work = FULL_DIR / f"python_{algorithm}.db"
        checkpoint_copy(work)
        assignments = FULL_DIR / f"python_{algorithm}_assignments.json"
        scored = subprocess.run(
            [sys.executable, "-I", str(Path(__file__).with_name("score_identification.py")),
             str(work), str(labels_path), "--assignments", str(assignments)],
            check=True, capture_output=True, text=True,
        )
        work.unlink()
        score = json.loads(scored.stdout)
        print(f"full/{algorithm}: {elapsed:.1f}s {score}")
        out["python"][algorithm] = {
            "seconds": elapsed, "task": task, "score": score, "assignments": str(assignments),
        }
    db.engine.dispose()
    (OUT / "full.json").write_text(json.dumps(out, indent=1), encoding="utf-8")


if __name__ == "__main__":
    main()
