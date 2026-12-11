"""Generate the baseline SQL schema for the Rust port (plan task P0-4).

Creates a fresh database in a throwaway profile, runs every Alembic migration
to head plus ``ensure_vec_tables()``, and writes:

  docs/rust-port/schema/alembic_head_full.sql   every object incl. vec0 + shadow tables
  docs/rust-port/schema/baseline.sql            regular tables/indexes only: the Rust
                                                migration 0001 (vec0 tables are created at
                                                runtime, alembic_version is handled separately)
  docs/rust-port/schema/HEAD                    the Alembic head revision id

With ``--compare DB`` the given database is first COPIED into the scratch dir
(never opened in place) and its schema is diffed against the fresh head schema.

    uv run python scripts/rust_port/dump_baseline_schema.py [--compare PATH_TO_omoide.db]
"""

from __future__ import annotations

import argparse
import logging
import re
import shutil
import sqlite3
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _isolate import python_source_root
from _isolate import REPO_ROOT, assert_isolated, isolate  # noqa: E402

OUT_DIR = REPO_ROOT / "docs" / "rust-port" / "schema"
VEC_TABLES = ("media_embeddings", "face_embeddings", "person_embeddings", "scene_embeddings")
TYPE_ORDER = {"table": 0, "index": 1, "view": 2, "trigger": 3}


def _is_vec_object(name: str, tbl_name: str) -> bool:
    return any(
        n == vec or n.startswith(vec + "_") for vec in VEC_TABLES for n in (name, tbl_name)
    )


def _read_schema(db_path: Path) -> list[tuple[str, str, str, str]]:
    # Reading sqlite_master does not need the vec0 module loaded.
    con = sqlite3.connect(f"file:{db_path.as_posix()}?mode=ro", uri=True)
    try:
        rows = con.execute(
            "SELECT type, name, tbl_name, sql FROM sqlite_master WHERE sql IS NOT NULL"
        ).fetchall()
    finally:
        con.close()
    return sorted(rows, key=lambda r: (TYPE_ORDER.get(r[0], 9), r[2], r[1]))


def _normalize(sql: str) -> str:
    sql = re.sub(r"\s+", " ", sql).strip()
    return sql.replace('"', "").replace("( ", "(").replace(" )", ")")


def _write_sql(path: Path, header: str, rows) -> None:
    lines = [header.rstrip(), ""]
    for obj_type, name, _tbl, sql in rows:
        lines.append(f"-- {obj_type}: {name}")
        lines.append(sql.strip() + ";")
        lines.append("")
    path.write_text("\n".join(lines), encoding="utf-8", newline="\n")


def _head_revision() -> str:
    from alembic.config import Config
    from alembic.script import ScriptDirectory

    cfg = Config(str(python_source_root() / "alembic.ini"))
    cfg.set_main_option("script_location", str(python_source_root() / "alembic"))
    heads = ScriptDirectory.from_config(cfg).get_heads()
    if len(heads) != 1:
        raise RuntimeError(f"expected one Alembic head, got {heads}")
    return heads[0]


def _migrate_fresh_db() -> Path:
    from alembic import command
    from alembic.config import Config

    from app.config import settings
    from app.database import ensure_vec_tables

    cfg = Config(str(python_source_root() / "alembic.ini"))
    cfg.set_main_option("script_location", str(python_source_root() / "alembic"))
    command.upgrade(cfg, "head")
    ensure_vec_tables()
    return Path(settings.general.database_dir) / "omoide.db"


def _compare(source: Path, scratch: Path, head_rows) -> int:
    copy = scratch / "compare_copy.db"
    shutil.copy2(source, copy)
    for suffix in ("-wal", "-shm"):
        sidecar = source.with_name(source.name + suffix)
        if sidecar.exists():
            shutil.copy2(sidecar, copy.with_name(copy.name + suffix))
    other = {(t, n): _normalize(s) for t, n, _tb, s in _read_schema(copy)}
    fresh = {(t, n): _normalize(s) for t, n, _tb, s in head_rows}
    con = sqlite3.connect(f"file:{copy.as_posix()}?mode=ro", uri=True)
    try:
        version = con.execute("SELECT version_num FROM alembic_version").fetchall()
    except sqlite3.Error:
        version = "no alembic_version table"
    finally:
        con.close()
    print(f"\nCompared copy of {source} (alembic_version={version})")
    diffs = 0
    for key in sorted(set(other) | set(fresh)):
        if key not in other:
            print(f"  only in fresh head : {key[0]} {key[1]}")
        elif key not in fresh:
            print(f"  only in compared DB: {key[0]} {key[1]}")
        elif other[key] != fresh[key]:
            print(f"  differs            : {key[0]} {key[1]}\n    head : {fresh[key]}\n    other: {other[key]}")
        else:
            continue
        diffs += 1
    print(f"  {diffs} difference(s)")
    return diffs


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compare", type=Path, action="append", default=[])
    args = parser.parse_args()

    root = isolate()
    try:
        import app.api  # noqa: F401  (import order avoids the app.tasks cycle)

        assert_isolated(root)
        head = _head_revision()
        db_path = _migrate_fresh_db()
        rows = _read_schema(db_path)

        OUT_DIR.mkdir(parents=True, exist_ok=True)
        generated = "-- GENERATED by scripts/rust_port/dump_baseline_schema.py - do not edit by hand."
        _write_sql(
            OUT_DIR / "alembic_head_full.sql",
            f"{generated}\n-- Full schema of a fresh DB at Alembic head {head}, incl. vec0 virtual\n"
            "-- tables (created at runtime by ensure_vec_tables) and their shadow tables.",
            rows,
        )
        baseline = [
            r
            for r in rows
            if not _is_vec_object(r[1], r[2])
            and r[1] != "alembic_version"
            and not r[1].startswith("sqlite_")
        ]
        _write_sql(
            OUT_DIR / "baseline.sql",
            f"{generated}\n-- Rust migration 0001 baseline == schema at Alembic head {head}\n"
            "-- without vec0 tables (runtime) and without alembic_version.",
            baseline,
        )
        (OUT_DIR / "HEAD").write_text(head + "\n", encoding="utf-8", newline="\n")
        print(f"Alembic head {head}: {len(rows)} objects, {len(baseline)} in baseline -> {OUT_DIR}")

        for source in args.compare:
            _compare(source, root, rows)
    finally:
        logging.shutdown()
        try:
            from app.database import engine

            engine.dispose()
        except Exception:
            pass
        shutil.rmtree(root, ignore_errors=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
