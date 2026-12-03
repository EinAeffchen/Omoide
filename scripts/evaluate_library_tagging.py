"""Exercise real import/custom-tag paths in the isolated lab using read-only source media."""
from __future__ import annotations

import argparse
import asyncio
from datetime import datetime, UTC
import json
import os
from pathlib import Path
import shutil
import sqlite3
import sys
import time

import numpy as np

ROOT = Path(__file__).resolve().parents[1]
LAB = ROOT / ".data/tagging-lab"
sys.path.insert(0, str(ROOT))
os.environ["APPDATA"] = str(LAB / "appdata")


def run(args):
    from sqlalchemy import inspect, text
    from sqlmodel import Session, select
    import sqlite_vec
    import app.database as db
    import app.clip_onnx as clip
    from app.config import settings, save_settings
    from app.models import Media, Scene, ProcessingTask, Tag
    from app.processors.auto_tagger import AutoTagger
    from app.tagging_service import TagDetector, apply_tag_predictions
    from app.tasks.auto_tagging import run_custom_auto_tagging
    from app.tagging import PROMPT_TEMPLATES, aggregate_tag_scores
    from app.tagging_features import stored_vectors

    if not settings.general.data_dir.resolve().is_relative_to(LAB.resolve()):
        raise RuntimeError("Refusing to test against a non-lab profile")
    settings.general.write_xmp_sidecars = False
    settings.scan.auto_scan = False
    db.run_migrations()
    db.ensure_vec_tables()
    required = {"mediatagfeedback", "taggingfeature", "media"}
    if not required.issubset(inspect(db.engine).get_table_names()):
        raise RuntimeError("Lab schema migration did not finish")
    sample = json.loads((LAB / "library-sample.json").read_text())
    review = json.loads((LAB / "library-labels.json").read_text())
    source_root = Path(sample["source_profile"])
    source = sqlite3.connect((source_root / "database/omoide.db").as_uri() + "?mode=ro", uri=True)
    source.row_factory = sqlite3.Row
    source.enable_load_extension(True)
    sqlite_vec.load(source)
    source.enable_load_extension(False)
    selected = [item for item in sample["photos"] if str(item["id"]) in review["labels"]]
    selected += sample["videos"]
    ids = []
    with Session(db.engine) as session:
        for item in selected:
            if not Path(item["path"]).is_file():
                continue
            media_id = item["id"]
            row = source.execute("SELECT * FROM media WHERE id=?", (media_id,)).fetchone()
            if session.get(Media, media_id) is None:
                values = dict(row)
                if isinstance(values.get("xmp_state"), str):
                    values["xmp_state"] = json.loads(values["xmp_state"])
                session.add(Media.model_validate(values))
                session.flush()
            vector = source.execute("SELECT embedding FROM media_embeddings WHERE media_id=?", (media_id,)).fetchone()
            if vector:
                session.execute(text("DELETE FROM media_embeddings WHERE media_id=:id"), {"id": media_id})
                session.execute(text("INSERT INTO media_embeddings VALUES (:id,:embedding)"),
                                {"id": media_id, "embedding": vector[0]})
            thumb = source_root / ".omoide/thumbnails" / item["thumbnail_path"] if item.get("thumbnail_path") else None
            target = settings.general.thumb_dir / item["thumbnail_path"] if thumb else None
            if thumb and thumb.is_file() and target.resolve().is_relative_to(LAB.resolve()):
                target.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(thumb, target)
            if row["duration"] is not None:
                scenes = source.execute("SELECT * FROM scene WHERE media_id=? ORDER BY id", (media_id,)).fetchall()
                for scene_row in scenes:
                    scene = Scene.model_validate(dict(scene_row))
                    session.merge(scene)
                    session.flush()
                    stored = source.execute("SELECT embedding FROM scene_embeddings WHERE scene_id=?", (scene.id,)).fetchone()
                    if stored:
                        session.execute(text("DELETE FROM scene_embeddings WHERE scene_id=:id"), {"id": scene.id})
                        session.execute(text("INSERT INTO scene_embeddings(scene_id,media_id,embedding) VALUES (:sid,:mid,:embedding)"),
                            {"sid": scene.id, "mid": media_id, "embedding": stored[0]})
            ids.append(media_id)
        session.commit()
    source.close()
    encoder = clip.ClipEncoder(args.clip_model_dir, prefer_gpu=True)
    clip._clip_encoder = encoder
    names = review["tags"] + ["man", "woman"]
    old = encoder.encode_texts([template.format(tag=name) for name in names for template in PROMPT_TEMPLATES])
    old = old.reshape(len(names), len(PROMPT_TEMPLATES), -1).mean(axis=1)
    old /= np.maximum(np.linalg.norm(old, axis=1, keepdims=True), 1e-12)
    reports = {}
    with Session(db.engine) as session:
        old_scores = {}
        for media_id in ids:
            vector = stored_vectors(media_id, session)
            if vector is None:
                media = session.get(Media, media_id)
                if media.duration is None:
                    from app.frames import load_photo_scene
                    photo = load_photo_scene(Path(media.path))
                    try:
                        vector = encoder.encode_images([photo.rgb])
                    finally:
                        photo.image.close()
            if vector is not None:
                old_scores[media_id] = aggregate_tag_scores(old, vector).tolist()
        background = np.array(list(old_scores.values()))
        cutoffs = np.clip(background.mean(axis=0) + 2 * background.std(axis=0), 0.15, 0.30)
        reports["legacy"] = {str(key): [name for name, value, threshold in zip(names, values, cutoffs)
                                       if value > threshold] for key, values in old_scores.items()}
        for backend in ("clip", "hybrid"):
            settings.tagging.backend = backend
            settings.tagging.photo_views = "center"
            settings.tagging.ram_model_path = str(args.ram_model.resolve())
            detector = TagDetector(names, session)
            started = time.perf_counter()
            predictions = {}
            for index, media_id in enumerate(ids):
                media = session.get(Media, media_id)
                values = detector.predict(media, session)
                predictions[str(media_id)] = [name for name, prediction in values.items() if prediction.matched]
                # Exercise actual writes only in the disposable profile.
                apply_tag_predictions(session, media, values)
                session.commit()
                if index % 8 == 0:
                    print(f"Library {backend}: {index + 1}/{len(ids)}", flush=True)
            reports[backend] = predictions
            reports[backend + "_seconds"] = time.perf_counter() - started
        # Normal processor, custom-tag job and persistent correction round trip.
        first_id = ids[0]
        media = session.get(Media, first_id)
        processor = AutoTagger()
        processor._detector = detector
        media.embeddings_created, media.ran_auto_tagging = True, False
        session.add(media)
        session.commit()
        processor.process(media, session, [])
        assert media.ran_auto_tagging
        task = ProcessingTask(task_type="auto_tag_custom")
        session.add(task)
        session.commit()
        task_id = task.id
    # Executes the same detector over the copied lab items, never the source.
    run_custom_auto_tagging(task_id, ["person", "bird"])
    with Session(db.engine) as session:
        assert session.get(ProcessingTask, task_id).status == "completed"
        import importlib
        tag_api = importlib.import_module("app.api.tags")
        photo_id = next(media_id for media_id in ids if reports["hybrid"].get(str(media_id)))
        tag_name = reports["hybrid"][str(photo_id)][0]
        tag = session.exec(select(Tag).where(Tag.name == tag_name)).one()
        tag_api.remove_tag_from_media(photo_id, tag.id, session)
        values = detector.predict(session.get(Media, photo_id), session)
        apply_tag_predictions(session, session.get(Media, photo_id), values)
        session.commit()
        from app.models import MediaTagLink
        assert session.get(MediaTagLink, (photo_id, tag.id)) is None
        tag_api.attach_tag_to_media(photo_id, tag.id, session)
        assert session.get(MediaTagLink, (photo_id, tag.id)).auto_score is None
    results = {}
    for method in ("legacy", "clip", "hybrid"):
        tp = fp = fn = 0
        for media_id, labels in review["labels"].items():
            if not all(media_id in reports[variant] for variant in ("legacy", "clip", "hybrid")):
                continue
            predicted = set(reports[method][media_id])
            unknown = set(review["unknown"].get(media_id, []))
            for tag in review["tags"]:
                if tag in unknown:
                    continue
                positive, actual = tag in predicted, tag in labels
                tp += positive and actual
                fp += positive and not actual
                fn += not positive and actual
        results[method] = {"precision": tp / max(1, tp + fp), "recall": tp / max(1, tp + fn),
                           "tp": tp, "fp": fp, "fn": fn}
    reports["spot_check"] = results
    reports["note"] = review["note"]
    reports["integration"] = "normal processor, custom task, reject/rerun/restore passed"
    (LAB / "library-evaluation.json").write_text(json.dumps(reports, indent=2), encoding="utf-8")
    settings.tagging.backend = "hybrid"
    settings.tagging.ram_model_path = str(args.ram_model.resolve())
    save_settings(settings)
    print(json.dumps({"spot_check": results, "clip_seconds": reports["clip_seconds"],
        "hybrid_seconds": reports["hybrid_seconds"], "integration": reports["integration"],
        "tested_items": len(ids), "profile": str(settings.general.data_dir)}, indent=2))


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--clip-model-dir", type=Path, required=True)
    parser.add_argument("--ram-model", type=Path, required=True)
    run(parser.parse_args())
