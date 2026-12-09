"""Seed only an empty, server-initialized P5-3 disposable profile. No app import."""
from pathlib import Path
import shutil
import sqlite3

repo = Path(__file__).resolve().parents[5]
root = repo / "out" / "web-smoke" / "p5-3" / "appdata" / "omoide"
db = root / "database" / "omoide.db"
assert db.is_file(), "Start the isolated P5-3 server once to initialize its schema"
assert db.resolve().is_relative_to((repo / "out" / "web-smoke" / "p5-3").resolve())
with sqlite3.connect(db) as connection:
    assert connection.execute("SELECT count(*) FROM media").fetchone()[0] == 0, "Fixture must be empty; seed only once"
    assert connection.execute("SELECT count(*) FROM person").fetchone()[0] == 0
    for media_id, lat, lon in [(1,35.680,139.760),(2,35.681,139.761),(3,48.857,2.352)]:
        thumb = f"0/旅行 & {media_id}.png"
        connection.execute("""INSERT INTO media (id,path,filename,thumbnail_path,size,views,
            inserted_at,created_at,faces_extracted,embeddings_created,ran_auto_tagging,
            extracted_scenes,is_favorite) VALUES (?,?,?,?,?,0,?,?,1,1,1,1,0)""",
            (media_id,str(root / "fixture" / f"{media_id}.png"),f"{media_id}.png",thumb,100,
             "2026-01-01 10:00:00.000000","2026-01-01 10:00:00.000000"))
        connection.execute("INSERT INTO exifdata (media_id,lat,lon) VALUES (?,?,?)",(media_id,lat,lon))
        destination = root / ".omoide" / "thumbnails" / thumb
        destination.parent.mkdir(parents=True,exist_ok=True)
        shutil.copyfile(repo / "rust/crates/omoide-web/assets/omoide_header_light.png",destination)
    for person_id,name in [(1,'Aki <img src=x onerror="window.injected=true">'),(2,"Ren & Mei"),(3,"旅行")]:
        connection.execute("INSERT INTO person(id,name,views,is_favorite,appearance_count) VALUES (?,?,0,0,3)",(person_id,name))
        connection.execute("INSERT INTO face(id,media_id,person_id,thumbnail_path) VALUES (?,?,?,?)",(person_id,person_id,person_id,f"0/旅行 & {person_id}.png"))
        connection.execute("UPDATE person SET profile_face_id=? WHERE id=?",(person_id,person_id))
    for a,b,weight in [(1,2,8),(1,3,3),(2,3,1)]:
        connection.execute("INSERT INTO person_relationship(person_a_id,person_b_id,coappearance_count) VALUES (?,?,?)",(a,b,weight))
print(f"Seeded 3 media locations, 3 people and 3 relationships in {db}")
