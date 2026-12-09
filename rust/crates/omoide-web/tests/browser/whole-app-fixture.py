"""Whole-app seed in fixed P5-13 only. No app imports or model-cache writes.

Reuse the settings fixture's reference-shaped records, then provide actual
decodable photos and video frame thumbnails for real CLIP processing.
"""
from pathlib import Path
import json
import shutil
import sqlite3
import subprocess
import sys
from PIL import Image, ImageDraw

repo = Path(__file__).resolve().parents[5]
root = repo / "out/web-smoke/p5-13/appdata/omoide"
db = root / "database/omoide.db"
assert db.is_file() and root.resolve().is_relative_to((repo / "out/web-smoke/p5-13").resolve())
with sqlite3.connect(db) as con:
    empty = con.execute("SELECT count(*) FROM media").fetchone()[0] == 0
if empty:
    source = Path(__file__).with_name("settings-fixture.py")
    code = source.read_text(encoding="utf-8").replace("p5-11", "p5-13")
    old_argv = sys.argv
    sys.argv = [str(source), "seed"]
    exec(compile(code, str(source), "exec"), {"__name__":"__main__", "__file__":str(source)})
    sys.argv = old_argv
files = root / "fixture-media"
thumbs = root / ".omoide/thumbnails"
for mid in [1,3]:
    photo = Image.new("RGB", (600,450), "skyblue" if mid == 1 else "darkgreen")
    draw = ImageDraw.Draw(photo)
    draw.rectangle((0,250,600,450), fill="navy" if mid == 1 else "forestgreen")
    draw.ellipse((420,35,520,135), fill="gold")
    draw.polygon([(0,350),(150,130),(360,450)], fill="tan" if mid == 1 else "limegreen")
    target = files / f"Whole app landscape {mid}.png"
    photo.save(target)
    photo.resize((360,270)).save(thumbs / f"landscape-{mid}.png")
    with sqlite3.connect(db) as con:
        con.execute("UPDATE media SET path=?,filename=?,thumbnail_path=?,size=?,embeddings_created=0 WHERE id=?",
                    (str(target),target.name,f"landscape-{mid}.png",target.stat().st_size,mid))
ffmpeg = shutil.which("ffmpeg")
assert ffmpeg
with sqlite3.connect(db) as con:
    video = Path(con.execute("SELECT path FROM media WHERE id=2").fetchone()[0])
    assert video.resolve().is_relative_to(root.resolve())
    for sid, timestamp in [(1,.5),(2,1.2)]:
        subprocess.run([ffmpeg,"-v","error","-ss",str(timestamp),"-i",str(video),"-frames:v","1","-y",str(thumbs/f"scene-{sid}.png")],check=True)
        con.execute("UPDATE scene SET thumbnail_path=? WHERE id=?",(f"scene-{sid}.png",sid))
    con.execute("UPDATE media SET embeddings_created=0,is_favorite=(id=1)")
    con.execute("UPDATE media SET laplacian_score=5 WHERE id=3")
    con.execute("DELETE FROM processingtask")
    # Real task below computes these; no synthetic media/scene vectors.
    con.enable_load_extension(True)
    import sqlite_vec
    sqlite_vec.load(con)
    con.execute("DELETE FROM media_embeddings")
    con.execute("DELETE FROM scene_embeddings")
(repo / "out/web-smoke/p5-13/whole-app.json").write_text(json.dumps({"upload":str(files/"Whole app landscape 1.png"),"media_ids":[1,2,3]}),encoding="utf-8")
print("Whole-app records ready; media/scene embeddings must now be produced by the actual Rust worker")
