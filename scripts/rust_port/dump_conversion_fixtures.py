"""Video conversion tasks (P3-9 reference, `app/tasks/conversion.py` and
`app/conversion.py`).

Builds a small video library with ffmpeg's test sources in
`fixtures/out/conversion/library/` (2 s, 160x120): GIF, HEVC in MKV,
H.264 + PCM in MOV, MPEG-4 in AVI, a broken AVI, a playable MP4 and WebM,
`clip.avi` next to an existing `clip.mp4`, HEVC in `UPPER.MP4`, and a
media row for a file that doesn't exist. The base database is the
processing fixture's `scanned.db` with every duration cleared (so its own
videos are left alone) plus one media row per library video.

Steps (every one from `base.db`):
- `keep`, then `keep_again` (continues): `run_convert_unplayable_videos`
  with `auto_convert: keep_original` (the second run finds the copies).
- `replace_readonly`: `replace_original` on the read-only library (every
  conversion is refused).
- `replace`: `replace_original` on a writable copy of the library: names
  change, `clip (1).mp4`, `UPPER.MP4` replaced in place.
- `single`: `run_convert_media(media of b_hevc.mkv, keep_original)`.
- `single_missing`: `run_convert_media` for a media id that doesn't exist.

Library paths are written as `{LIB}` in the ops and settings; each side
substitutes its own directory.

Writes `fixtures/out/conversion/`: `library/`, `base.db`, `conversion.json`
(per step: settings, ops, the task row, failures as `(path, reason)` with
`{LIB}`, the `converted/` folder (name, size, stream codecs), the video
media rows and the library listing (name, size, codecs)).

    .venv/Scripts/python -I -W ignore scripts/rust_port/dump_conversion_fixtures.py
"""
from __future__ import annotations

import json
import shutil
import sqlite3
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _isolate import REPO_ROOT, assert_isolated, isolate  # noqa: E402

FIXTURES = REPO_ROOT / "docs" / "rust-port" / "fixtures"
OUT = FIXTURES / "out" / "conversion"
LIBRARY = OUT / "library"
SOURCE_DB = FIXTURES / "out" / "processing" / "scanned.db"

SRC = ["-f", "lavfi", "-i", "testsrc=duration=2:size=160x120:rate=10"]
TONE = ["-f", "lavfi", "-i", "sine=frequency=440:duration=2"]
VIDEOS = {
    "a_anim.gif": [*SRC, "-c:v", "gif"],
    "b_hevc.mkv": [*SRC, "-c:v", "libx265", "-x265-params", "log-level=none", "-pix_fmt", "yuv420p"],
    "c_pcm.mov": [*SRC, *TONE, "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "pcm_s16le"],
    "d_mpeg4.avi": [*SRC, "-c:v", "mpeg4"],
    "g_ok.mp4": [*SRC, *TONE, "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac"],
    "h_vp9.webm": [*SRC, "-c:v", "libvpx-vp9", "-b:v", "100k"],
    "clip.avi": [*SRC, "-c:v", "mpeg4"],
    "clip.mp4": [*SRC, "-c:v", "libx264", "-pix_fmt", "yuv420p"],
    "UPPER.MP4": [*SRC, "-c:v", "libx265", "-x265-params", "log-level=none", "-pix_fmt", "yuv420p", "-tag:v", "hvc1"],
}
MEDIA = [  # (name, exists) in insert order; clip.mp4 is not a media row
    "a_anim.gif", "b_hevc.mkv", "c_pcm.mov", "d_mpeg4.avi", "e_broken.avi", "f_missing.avi",
    "g_ok.mp4", "h_vp9.webm", "clip.avi", "UPPER.MP4",
]

CONFIG = {
    "general": {
        "write_location_to_files": False,
        "write_xmp_sidecars": False,
        "update_check_repo": None,
        "media_dirs": [{"path": "{LIB}", "read_only": True}],
    },
    "scan": {"auto_scan": False},
    "processors": {"prefer_gpu": False},
}


def make_library() -> None:
    LIBRARY.mkdir(parents=True)
    for name, args in VIDEOS.items():
        subprocess.run(
            ["ffmpeg", "-v", "error", "-y", *args, "-shortest", str(LIBRARY / name)], check=True
        )
    (LIBRARY / "e_broken.avi").write_bytes(b"RIFF\x00\x10\x00\x00AVI LIST" + bytes(range(256)) * 16)


def base_ops() -> list[str]:
    ops = ["UPDATE media SET duration = NULL"]
    for name in MEDIA:
        size = (LIBRARY / name).stat().st_size if (LIBRARY / name).exists() else 1234
        ops.append(
            "INSERT INTO media (path, filename, size, views, inserted_at, created_at, faces_extracted, "
            "embeddings_created, ran_auto_tagging, extracted_scenes, is_favorite, missing_confirmed, duration) "
            f"VALUES ('{{LIB}}\\{name}', '{name}', {size}, 0, '2024-01-01 00:00:00.000000', "
            "'2024-01-01 00:00:00.000000', 0, 0, 0, 0, 0, 0, 2.0)"
        )
    return ops


def probe(path: Path) -> list:
    out = subprocess.run(
        ["ffprobe", "-v", "error", "-print_format", "json", "-show_streams", str(path)],
        capture_output=True, text=True,
    ).stdout
    streams = json.loads(out or "{}").get("streams", [])
    return [[s.get("codec_type"), s.get("codec_name")] for s in streams]


def listing(folder: Path) -> list:
    if not folder.exists():
        return []
    return [[p.name, p.stat().st_size, probe(p)] for p in sorted(folder.iterdir(), key=lambda p: p.name)]


def main() -> None:
    import yaml

    if OUT.exists():
        shutil.rmtree(OUT)
    OUT.mkdir(parents=True)
    make_library()

    root = isolate()
    profile = root / "profile"
    config_dir = root / "omoide"
    config_dir.mkdir()
    profile.mkdir()
    (profile / "config.yaml").write_text(
        yaml.safe_dump(json.loads(json.dumps(CONFIG).replace("{LIB}", str(LIBRARY).replace("\\", "\\\\"))), sort_keys=False),
        encoding="utf-8",
    )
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
    from app.tasks.conversion import run_convert_media, run_convert_unplayable_videos
    from app.tasks.state import get_task_failures

    assert_isolated(root)

    # F129 (fixed in Rust): `_finish` refreshes the task before committing,
    # which drops `run_convert_media`'s `processed = 100` (a completed
    # conversion stays at its last percentage). Commit it first.
    import app.tasks.conversion as conversion_tasks

    python_finish = conversion_tasks._finish

    def finish_keeping_processed(session, task, status):
        session.add(task)
        session.commit()
        python_finish(session, task, status)

    conversion_tasks._finish = finish_keeping_processed

    db_path = Path(settings.general.database_dir) / "omoide.db"
    db_path.parent.mkdir(parents=True, exist_ok=True)
    converted = settings.general.omoide_dir / "converted"

    def use_db(source: Path) -> None:
        db.engine.dispose()
        for suffix in ("", "-wal", "-shm"):
            Path(str(db_path) + suffix).unlink(missing_ok=True)
        shutil.copyfile(source, db_path)
        db.run_migrations()
        db.ensure_vec_tables()

    def rows(sql: str) -> list[dict]:
        with db.engine.connect() as con:
            result = con.execute(text(sql))
            keys = list(result.keys())
            return [dict(zip(keys, r)) for r in result.fetchall()]

    # base.db: the scanned database plus the video rows (`{LIB}` kept)
    use_db(SOURCE_DB)
    with db.engine.begin() as con:
        for sql in base_ops():
            con.execute(text(sql))
    db.engine.dispose()
    con = sqlite3.connect(db_path)
    try:
        con.execute("PRAGMA wal_checkpoint(TRUNCATE)")
    finally:
        con.close()
    shutil.copyfile(db_path, OUT / "base.db")
    hevc_id = rows("SELECT id FROM media WHERE filename = 'b_hevc.mkv'")[0]["id"]

    steps_in = [
        {"name": "keep", "fresh": True, "mode": "keep_original", "writable": False, "run": "unplayable"},
        {"name": "keep_again", "fresh": False, "mode": "keep_original", "writable": False, "run": "unplayable"},
        {"name": "replace_readonly", "fresh": True, "mode": "replace_original", "writable": False, "run": "unplayable"},
        {"name": "replace", "fresh": True, "mode": "replace_original", "writable": True, "run": "unplayable"},
        {"name": "single", "fresh": True, "mode": "keep_original", "writable": False, "run": "single", "media_id": hevc_id},
        {"name": "single_missing", "fresh": True, "mode": "keep_original", "writable": False, "run": "single", "media_id": 99999},
    ]
    work = root / "work_library"
    steps = []
    for step in steps_in:
        lib = LIBRARY
        if step["writable"]:
            if work.exists():
                shutil.rmtree(work)
            shutil.copytree(LIBRARY, work)
            lib = work
        if step["fresh"]:
            shutil.rmtree(converted, ignore_errors=True)
            use_db(OUT / "base.db")
            with db.engine.begin() as con:
                con.execute(text("UPDATE media SET path = replace(path, '{LIB}', :lib)"), {"lib": str(lib)})
        settings.general.media_dirs = [MediaDirectory(path=lib, read_only=not step["writable"])]
        settings.video.auto_convert = step["mode"]
        with Session(db.engine) as s:
            task = ProcessingTask(task_type="convert_videos" if step["run"] == "unplayable" else "convert_media", total=0, processed=0)
            s.add(task)
            s.commit()
            s.refresh(task)
            task_id = task.id
        if step["run"] == "unplayable":
            run_convert_unplayable_videos(task_id)
        else:
            run_convert_media(task_id, step["media_id"], step["mode"])
        with Session(db.engine) as s:
            t = s.get(ProcessingTask, task_id)
            task_row = {"task_type": t.task_type, "status": str(t.status), "total": t.total, "processed": t.processed}
        unlib = lambda v: v.replace(str(lib), "{LIB}") if isinstance(v, str) else v  # noqa: E731
        state = {
            "failures": [[unlib(f.path), unlib(f.reason)] for f in get_task_failures(task_id)],
            "converted": listing(converted),
            "media": [
                {k: unlib(v) for k, v in r.items()}
                for r in rows("SELECT id, path, filename, size FROM media WHERE duration IS NOT NULL ORDER BY id")
            ],
            "library": listing(lib),
        }
        print(
            f"{step['name']}: {task_row}, {len(state['failures'])} failures, "
            f"{[c[0] for c in state['converted']]} converted"
        )
        for f in state["failures"]:
            print("   ", f[0], "->", f[1][:100].replace("\n", " "))
        steps.append({**step, "task_row": task_row, "state": state})
    db.engine.dispose()
    (OUT / "conversion.json").write_text(
        json.dumps({"config": CONFIG, "base_ops": base_ops(), "steps": steps}, indent=1), encoding="utf-8"
    )


if __name__ == "__main__":
    main()
