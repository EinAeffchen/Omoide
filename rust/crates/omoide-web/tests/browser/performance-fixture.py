"""10,000 synthetic records in fixed P5-12 scratch only. Never imports app."""
from pathlib import Path
import sqlite3

repo = Path(__file__).resolve().parents[5]
root = (repo / "out/web-smoke/p5-12/appdata/omoide").resolve()
db = root / "database/omoide.db"
assert db.is_file() and root.is_relative_to((repo / "out/web-smoke/p5-12").resolve())
thumb = root / ".omoide/thumbnails/0/perf.svg"
thumb.parent.mkdir(parents=True, exist_ok=True)
thumb.write_text('<svg xmlns="http://www.w3.org/2000/svg" width="400" height="400">'
                 '<rect width="400" height="400" fill="#386bb0"/></svg>', encoding="utf-8")
with sqlite3.connect(db) as con:
    count = con.execute("SELECT count(*) FROM media").fetchone()[0]
    assert count in (0, 10000), "Seed only an empty isolated library"
    if not count:
        con.executemany("""INSERT INTO media(id,path,filename,thumbnail_path,size,width,height,views,
            inserted_at,created_at,faces_extracted,embeddings_created,ran_auto_tagging,
            extracted_scenes,is_favorite) VALUES(?,?,?,?,1,400,400,0,?,?,1,1,1,1,0)""",
            [(i, str(root / "fixture-media" / f"{i}.jpg"), f"Performance {i:05}.jpg", "0/perf.svg",
              f"2026-01-01 00:00:00.{i:06}", f"2026-01-01 00:00:00.{i:06}")
             for i in range(1,10001)])
print("10000 fixed disposable media rows ready")
