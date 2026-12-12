"""Synthetic saved-run browser fixture; never imports the app or opens real profiles."""
from pathlib import Path
import json
import sqlite3
import sys
from PIL import Image

repo = Path(__file__).resolve().parents[5]
root = repo / "out/web-smoke/resume"
profile = root / "appdata/omoide"
assert root.resolve().is_relative_to((repo / "out/web-smoke").resolve())
mode = sys.argv[1]
if mode == "prepare":
    profile.mkdir(parents=True, exist_ok=False)
    static = repo / "rust/target/dx/omoide-web/debug/web/public"
    assert (static / "index.html").is_file()
    config = f"""general:
  data_dir: {json.dumps(str(profile))}
  static_dir: {json.dumps(str(static))}
  media_dirs: []
  write_xmp_sidecars: false
scan:
  auto_scan: false
processors:
  exif_processor_active: false
  blur_processor_active: false
  image_embedding_processor_active: false
  face_processor_active: false
tagging:
  auto_tagging: false
"""
    (profile / "config.yaml").write_text(config, encoding="utf-8")
elif mode == "seed":
    with sqlite3.connect(profile / "database/omoide.db") as c:
        assert c.execute("SELECT count(*) FROM media").fetchone()[0] == 0
        media = root / "media"
        media.mkdir()
        thumbs = profile / ".omoide/thumbnails/0"
        thumbs.mkdir(parents=True, exist_ok=True)
        # Slow enough to exercise a running Pause, without inference/models.
        image = Image.new("RGB", (768, 768), (141, 115, 89))
        for i in range(1, 131):
            path = media / f"photo-{i}.png"
            image.save(path)
            thumb = image.resize((96, 96))
            thumb.save(thumbs / f"{i}.jpg")
            c.execute("""INSERT INTO media (id, path, filename, size, views,
                inserted_at, created_at, faces_extracted, embeddings_created,
                ran_auto_tagging, extracted_scenes, is_favorite, missing_confirmed, laplacian_score,
                thumbnail_path, width, height)
                VALUES (?, ?, ?, 1, 0, '2026-01-01 00:00:00.000000', '2026-01-01 00:00:00.000000', 1, 1, 1, 1, 0, 0, 999, ?, 768, 768)""",
                (i, str(path), path.name, f"0/{i}.jpg"))
elif mode == "mark-completed":
    with sqlite3.connect(profile / "database/omoide.db") as c:
        c.execute("UPDATE media SET laplacian_score = 1234567 WHERE id <= ?", (int(sys.argv[2]),))
elif mode == "verify":
    with sqlite3.connect(profile / "database/omoide.db") as c:
        count = c.execute("SELECT count(*) FROM media WHERE laplacian_score = 1234567").fetchone()[0]
        assert count == int(sys.argv[2]), (count, sys.argv[2])
        assert c.execute("SELECT count(*) FROM processor_run_item").fetchone()[0] == 0
else:
    raise ValueError(mode)
print(mode)
