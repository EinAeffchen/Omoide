"""P5-4 browser fixture management; only the fixed disposable profile is writable."""
from pathlib import Path
import sqlite3
import sys

repo = Path(__file__).resolve().parents[5]
root = repo / "out/web-smoke/p5-4/appdata/omoide"
db = root / "database/omoide.db"
assert db.is_file() and db.resolve().is_relative_to((repo / "out/web-smoke/p5-4").resolve())
mode = sys.argv[1]
with sqlite3.connect(db) as connection:
    if mode == "reset":
        assert connection.execute("SELECT count(*) FROM media").fetchone()[0] == 0, "Task fixture must contain no media"
        connection.execute("DELETE FROM processingtask")
        mode = "seed"
    if mode == "seed":
        assert connection.execute("SELECT count(*) FROM processingtask").fetchone()[0] == 0, "Seed only an empty task table"
        connection.execute("INSERT INTO processingtask VALUES (?,?,?,100,25,?,?,NULL)",
            ("fixture-running","find_duplicates","running","2026-01-01 10:00:00.000000","2026-01-01 10:00:00.000000"))
        connection.execute("INSERT INTO processingtask VALUES (?,?,?,1,1,?,?,?)",
            ("baseline-scan","scan","completed",*( ["2026-01-01 10:00:00.000000"] * 3)))
    elif mode == "complete":
        task_id = sys.argv[2]
        connection.execute("UPDATE processingtask SET status='completed',processed=total,finished_at='2026-12-09 10:00:00.000000' WHERE id=?",(task_id,))
    elif mode == "fast-scan":
        connection.execute("INSERT INTO processingtask VALUES (?,?,?,1,1,?,?,?)",
            ("fast-scan","scan","completed",*( ["2026-12-09 12:00:00.000000"] * 3)))
    else:
        raise ValueError(mode)
print(mode)
