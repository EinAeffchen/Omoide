"""Compare real CPU processing on the disposable import profiles from beta.py.

Copies cached CLIP/InsightFace weights; never links writable model caches.
The profiles and media must already be inside workspace out/. No app imports.
"""
from __future__ import annotations

import argparse
import json
from pathlib import Path
import shutil
import statistics
import time

import numpy as np
import yaml

from beta import REPO_ROOT, Server, connect, request, safe_source
from _isolate import real_config_dir


def process(base, path, body=None):
    started = time.perf_counter()
    task = request(base, path, "POST", body)
    deadline = time.monotonic() + 1800
    while time.monotonic() < deadline:
        task = request(base, f"/api/tasks/{task['id']}")
        if task["status"] in {"completed", "failed", "cancelled"}:
            assert task["status"] == "completed", task
            return {"seconds": time.perf_counter() - started,
                    "processed": task["processed"], "total": task["total"]}
        time.sleep(.1)
    raise RuntimeError("processing timed out")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--beta", type=Path, required=True)
    parser.add_argument("--server", type=Path, required=True)
    parser.add_argument("--models", type=Path, default=real_config_dir() / "models")
    parser.add_argument("--repetitions", type=int, default=3)
    args = parser.parse_args()
    if args.repetitions < 1:
        parser.error("--repetitions must be positive")
    root = args.beta.resolve(strict=True)
    if not root.is_relative_to((REPO_ROOT / "out").resolve()):
        parser.error("--beta must be a disposable directory under out/")
    models = safe_source(args.models)
    report = {"device": "CPU", "processors": ["exif", "blur", "embedding_extractor", "faces"], "results": {}}
    output = root / "models-report.json"
    def save():
        output.write_text(json.dumps(report, indent=2)+"\n", encoding="utf-8")
    vectors = {}
    face_vectors = {}
    try:
        for kind in ("python", "rust"):
            server_root = root / f"import-{kind}"
            profile = server_root / "profile"
            if not profile.is_dir():
                raise ValueError("Run beta.py successfully before the model comparison")
            if not profile.resolve().is_relative_to(root) or not (server_root / "omoide").resolve().is_relative_to(root):
                raise ValueError("profile/cache junction escaped the disposable beta directory")
            with connect(profile / "database/omoide.db") as c:
                paths = [Path(r[0]).resolve() for r in c.execute("SELECT path FROM media")]
                ids = [r[0] for r in c.execute("SELECT id FROM media ORDER BY id")]
            assert paths and all(p.is_relative_to(root / "sample-media") for p in paths), "media escaped disposable copy"
            config_path = profile / "config.yaml"
            cfg = yaml.safe_load(config_path.read_text(encoding="utf-8"))
            name = cfg["ai"]["clip_model"].lower()
            clips = [p for p in (models / "clip").iterdir() if p.is_dir() and p.name.split("__")[0].lower() == name]
            if len(clips) != 1:
                raise ValueError("Exactly one matching cached CLIP model is required")
            dest_models = server_root / "omoide/models"
            destinations = (dest_models / "clip" / clips[0].name, dest_models / "models/buffalo_l")
            if not all(path.resolve().is_relative_to(root) for path in destinations):
                raise ValueError("model cache junction escaped the disposable beta directory")
            print(f"Copying cached CPU models for {kind}", flush=True)
            shutil.copytree(clips[0], dest_models / "clip" / clips[0].name, dirs_exist_ok=True)
            shutil.copytree(models / "models/buffalo_l", dest_models / "models/buffalo_l", dirs_exist_ok=True)
            cfg["processors"].update({"image_embedding_processor_active": True, "face_processor_active": True,
                                     "exif_processor_active": True, "blur_processor_active": True, "prefer_gpu": False})
            cfg["face_recognition"]["face_detection_model"] = "buffalo_l"
            cfg["tagging"]["auto_tagging"] = False
            config_path.write_text(yaml.safe_dump(cfg, sort_keys=False), encoding="utf-8")
            with Server(server_root, kind, args.server.resolve(strict=True)) as server:
                print(f"{kind}: cold processing of {len(ids)} copied photos", flush=True)
                cold = process(server.base, "/api/tasks/process_media")
                warmup = process(server.base, "/api/tasks/run_processors_for_media", {
                    "media_ids": ids[:4], "processor_names": report["processors"],
                })
                print(f"{kind}: warm forced processing of {len(ids)} copied photos", flush=True)
                runs = []
                for _ in range(args.repetitions):
                    run = process(server.base, "/api/tasks/run_processors_for_media", {
                        "media_ids": ids, "processor_names": report["processors"],
                    })
                    assert run["processed"] == len(ids) * len(report["processors"]), run
                    runs.append(run)
                warm = {**runs[-1], "seconds": statistics.median(run["seconds"] for run in runs),
                        "runs_seconds": [run["seconds"] for run in runs]}
            with connect(profile / "database/omoide.db") as c:
                vectors[kind] = {name: np.frombuffer(blob, dtype="<f4") for name, blob in c.execute(
                    "SELECT media.filename, media_embeddings.embedding FROM media JOIN media_embeddings ON media.id=media_embeddings.media_id")}
                faces = c.execute("SELECT count(*) FROM face").fetchone()[0]
                face_vectors[kind] = {(filename, tuple(json.loads(bbox))): np.frombuffer(blob, dtype="<f4")
                    for filename, bbox, blob in c.execute("SELECT media.filename, face.bbox, face_embeddings.embedding FROM face JOIN media ON media.id=face.media_id JOIN face_embeddings ON face_embeddings.face_id=face.id")}
                failed = c.execute("SELECT count(*) FROM media WHERE processing_error IS NOT NULL").fetchone()[0]
            assert len(vectors[kind]) == len(ids), "missing embeddings"
            assert failed == 0, f"{kind}: media processing errors"
            report["results"][kind] = {"cold": cold, "warmup": warmup, "warm": warm, "media_vectors": len(vectors[kind]), "faces": faces}
            save()
        assert vectors["python"].keys() == vectors["rust"].keys()
        cosines = [float(np.dot(v, vectors["rust"][name]) / (np.linalg.norm(v)*np.linalg.norm(vectors["rust"][name])))
                   for name, v in vectors["python"].items()]
        report["min_media_cosine"] = min(cosines)
        assert min(cosines) >= .999, "CLIP compatibility gate failed"
        assert face_vectors["python"].keys() == face_vectors["rust"].keys(), "face boxes differ"
        face_cosines = [float(np.dot(v, face_vectors["rust"][key]) / (np.linalg.norm(v)*np.linalg.norm(face_vectors["rust"][key])))
                        for key, v in face_vectors["python"].items()]
        report["min_face_cosine"] = min(face_cosines) if face_cosines else None
        assert not face_cosines or min(face_cosines) >= .995, "ArcFace compatibility gate failed"
        report["warm_speedup"] = report["results"]["python"]["warm"]["seconds"] / report["results"]["rust"]["warm"]["seconds"]
        report["status"] = "passed" if report["warm_speedup"] >= 1 else "performance_gate_failed"
        save()
        print(json.dumps(report, indent=2))
        return 0 if report["status"] == "passed" else 1
    except Exception as error:
        report.update(status="failed", error=str(error))
        save()
        raise


if __name__ == "__main__":
    raise SystemExit(main())
