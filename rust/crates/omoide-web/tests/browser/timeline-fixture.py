"""Q7 synthetic fixture. Standard library only; no app imports or personal data."""
from pathlib import Path
import json
import os
import sqlite3
import sys

repo = Path(__file__).resolve().parents[5]
root = Path(os.environ["OMOIDE_TIMELINE_TEST_ROOT"]).resolve()
assert root.is_relative_to((repo / "out/web-smoke").resolve())
profile = root / "appdata/omoide"
if sys.argv[1] == "prepare":
    profile.mkdir(parents=True, exist_ok=False)
    static = repo / "rust/target/dx/omoide-web/debug/web/public"
    assert (static / "index.html").is_file()
    config = {
        "general": {"static_dir": str(static), "media_dirs": [], "enable_people": True, "update_check_repo": None, "write_xmp_sidecars": False},
        "scan": {"auto_scan": False},
        "processors": {"image_embedding_processor_active": False, "face_processor_active": False},
        "tagging": {"auto_tagging": False},
    }
    (profile / "config.yaml").write_text(json.dumps(config), encoding="utf-8")
elif sys.argv[1] == "seed":
    db = profile / "database/omoide.db"
    assert db.is_file()
    thumbnail = profile / ".omoide/thumbnails/timeline.svg"
    thumbnail.parent.mkdir(parents=True, exist_ok=True)
    thumbnail.write_text('<svg xmlns="http://www.w3.org/2000/svg" width="120" height="90"><rect width="120" height="90" fill="#c06b49"/></svg>', encoding="utf-8")
    media = root / "media"
    media.mkdir()
    with sqlite3.connect(db) as c:
        assert c.execute("SELECT count(*) FROM media").fetchone()[0] == 0
        c.execute("INSERT INTO person(id,name,views,is_favorite,appearance_count) VALUES (1,'Timeline fixture',0,0,130)")
        for mid in range(1, 131):
            original = media / f"photo-{mid}.svg"
            original.write_bytes(thumbnail.read_bytes())
            c.execute("""INSERT INTO media(id,path,filename,size,views,inserted_at,created_at,
                is_favorite,faces_extracted,embeddings_created,ran_auto_tagging,extracted_scenes,
                missing_confirmed,thumbnail_path,width,height)
                VALUES (?,?,?,1,0,'2026-01-01 00:00:00.000000','2026-01-03 12:00:00.000000',
                    0,1,1,1,1,0,'timeline.svg',120,90)""", (mid,str(original),original.name))
            c.execute("INSERT INTO personmedialink(person_id,media_id,created_at) VALUES (1,?,'2026-01-01 00:00:00.000000')", (mid,))
        c.execute("""INSERT INTO timelineevent(id,person_id,title,event_date,recurrence) VALUES
            (1,1,'Older event','2026-01-01',NULL), (2,1,'Same-day event','2026-01-03',NULL),
            (3,1,'Yearly same-day','2000-01-03','yearly'), (4,1,'Yearly between photos','2000-01-02','yearly')""")
else:
    raise ValueError(sys.argv[1])
