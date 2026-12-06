"""Migration + read-compatibility fixtures for the Rust ``omoide-db`` crate (P1-5).

Works on an isolated COPY of the default development profile (see _isolate.py):

1. snapshots the copied DB as it is (an older Alembic revision with schema drift)
   -> docs/rust-port/fixtures/db/dev_before.db
2. lets the real Python code upgrade the copy (``run_migrations`` +
   ``ensure_vec_tables``) -> docs/rust-port/fixtures/db/dev_python_head.db
3. records what Python reads from the upgraded DB: row counts per table, the
   alembic revision, and KNN results (media/face/scene/person embeddings) for a
   few query vectors -> docs/rust-port/fixtures/db/dev_reference.json

The Rust tests upgrade their own copy of dev_before.db and must end up with the
same schema and data, and must return the same KNN results on dev_python_head.db.
Everything here contains personal data and stays gitignored.

    uv run python -W ignore scripts/rust_port/dump_migration_fixtures.py
"""

from __future__ import annotations

import json
import sqlite3
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _isolate import REPO_ROOT, assert_isolated, isolate_with_profile_copy, unlink_dirs  # noqa: E402

OUT = REPO_ROOT / "docs" / "rust-port" / "fixtures" / "db"
KNN_K = 10
QUERIES_PER_TABLE = 5
# (table, id column, extra columns)
VEC_TABLES = [
    ("media_embeddings", "media_id", []),
    ("face_embeddings", "face_id", ["person_id"]),
    ("scene_embeddings", "scene_id", ["media_id"]),
    ("person_embeddings", "rowid", ["person_id"]),
]


def backup(src: Path, dst: Path) -> None:
    """Consistent single-file copy (folds in the WAL); needs no vec0 module."""
    dst.unlink(missing_ok=True)
    with sqlite3.connect(f"file:{src.as_posix()}?mode=ro", uri=True) as s, sqlite3.connect(dst) as d:
        s.backup(d)
    d.close()
    s.close()


def revision(path: Path) -> str | None:
    with sqlite3.connect(f"file:{path.as_posix()}?mode=ro", uri=True) as con:
        try:
            return con.execute("SELECT version_num FROM alembic_version").fetchone()[0]
        except sqlite3.Error:
            return None


def main() -> None:
    root, profile = isolate_with_profile_copy(link_thumbnails=False)
    import shutil

    try:
        OUT.mkdir(parents=True, exist_ok=True)
        db_path = profile / "database" / "omoide.db"
        backup(db_path, OUT / "dev_before.db")
        before_rev = revision(OUT / "dev_before.db")
        print(f"dev_before.db: alembic {before_rev}")

        import app.api  # noqa: F401  (import order avoids the app.tasks cycle)
        from sqlalchemy import text
        from sqlmodel import Session

        from app import database as db
        from app.config import settings
        from app.vectors import vector_from_stored

        assert_isolated(root)
        db.run_migrations()
        db.ensure_vec_tables()

        reference: dict = {
            "generator": "scripts/rust_port/dump_migration_fixtures.py",
            "before_revision": before_rev,
            "clip_dim": settings.ai.clip_model_embedding_size,
            "knn_k": KNN_K,
        }
        with Session(db.engine) as session:
            reference["head_revision"] = session.exec(text("SELECT version_num FROM alembic_version")).one()[0]
            tables = [r[0] for r in session.exec(text(
                "SELECT name FROM sqlite_master WHERE type='table' AND sql NOT LIKE 'CREATE VIRTUAL%' "
                "AND name NOT LIKE 'sqlite_%' ORDER BY name"
            )).all()]
            reference["row_counts"] = {
                t: session.exec(text(f'SELECT COUNT(*) FROM "{t}"')).one()[0] for t in tables
            }
            knn: dict = {}
            for table, id_col, extra in VEC_TABLES:
                cols = ", ".join([id_col, *extra, "embedding"])
                rows = session.exec(text(
                    f"SELECT {cols} FROM {table} ORDER BY {id_col} LIMIT {QUERIES_PER_TABLE}"
                )).all()
                cases = []
                for row in rows:
                    query = vector_from_stored(row[-1])
                    result = session.exec(
                        text(f"SELECT {id_col}, distance FROM {table} WHERE embedding MATCH :q AND k = :k ORDER BY distance"),
                        params={"q": query.tobytes(), "k": KNN_K},
                    ).all()
                    cases.append({
                        "query_id": row[0],
                        "dim": int(query.shape[0]),
                        "results": [{"id": r[0], "distance": float(r[1])} for r in result],
                    })
                knn[table] = cases
            reference["knn"] = knn
            sample = session.exec(text(
                "SELECT id, path, filename, size, width, height, created_at, is_favorite, phash "
                "FROM media ORDER BY id LIMIT 5"
            )).all()
            reference["media_sample"] = [
                dict(zip(["id", "path", "filename", "size", "width", "height", "created_at", "is_favorite", "phash"], r))
                for r in sample
            ]
        db.engine.dispose()

        backup(db_path, OUT / "dev_python_head.db")
        (OUT / "dev_reference.json").write_text(
            json.dumps(reference, indent=1, ensure_ascii=False, default=str) + "\n", encoding="utf-8"
        )
        print(f"dev_python_head.db: alembic {reference['head_revision']}, "
              f"{sum(reference['row_counts'].values())} rows in {len(reference['row_counts'])} tables, "
              f"{sum(len(v) for v in reference['knn'].values())} KNN queries")
    finally:
        unlink_dirs(root)
        shutil.rmtree(root, ignore_errors=True)


if __name__ == "__main__":
    main()
