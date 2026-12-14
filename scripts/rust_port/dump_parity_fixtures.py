"""Dump Python reference outputs for the Rust parity tests (plan task P0-5).

Runs on a COPY of the default development profile (see _isolate.py). Models
are read from (and missing ones auto-downloaded into) the real models dir, as
the app itself would. Every inference runs on the CPU execution provider so the
reference is deterministic and independent of the GPU in this machine.

Output (gitignored): docs/rust-port/fixtures/
  media/synthetic/...           generated test media (orientation, alpha, HEIC, videos, ...)
  manifest.json                 every fixture media item: id, path, kind, sha256, source
  out/versions.json             Python package versions + settings used
  out/frames/<id>.png           PhotoScene.rgb (EXIF-oriented, <=1280 px, INTER_AREA): the
                                exact input of CLIP / faces / RAM, so model parity can be
                                tested independently of decoding
  out/frames/frames.json        frame shapes, PhotoScene.gray shape, draft-decode size
  out/clip/<model>/...          preprocess tensors, image + text embeddings, token ids
  out/faces/<detector>/...      raw SCRFD output, aligned crops, raw/flip/final embeddings,
                                full FaceProcessor decisions (padded retry, filters, frontality)
  out/ram/...                   RAM++ scores for every label
  out/tagging/...               tag prompts, tag matrix, per-media predictions (clip + hybrid)
  out/phash/...                 image + video hashes
  out/blur/...                  laplacian scores (+ a few gray arrays for CLAHE unit tests)
  out/scenes/...                frame info, keyframe cuts, full-decode cuts
  out/cluster/...               HDBSCAN attempts (PCA input, labels, probabilities, DBCV),
                                Chinese Whispers labels, person prototypes
  out/geocode/...               reverse geocoder results

    uv run python -W ignore scripts/rust_port/dump_parity_fixtures.py [--sections a,b] [--limit N]
        [--download-missing-clip]

Sections: media, frames, clip, faces, ram, tagging, phash, blur, scenes, cluster, geocode
(`media` must exist before the others; it is reused when present unless --sections media).
"""

from __future__ import annotations

import argparse
import hashlib
import importlib.metadata as md
import json
import logging
import shutil
import sqlite3
import subprocess
import sys
import time
from pathlib import Path
from types import SimpleNamespace
from typing import Any

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _isolate import python_source_root, prepare_reference_static
from _isolate import REPO_ROOT, assert_isolated, isolate_with_profile_copy, stable_hdbscan_mst_sort, unlink_dirs  # noqa: E402

FIXTURES = REPO_ROOT / "docs" / "rust-port" / "fixtures"
MEDIA = FIXTURES / "media"
SYNTH = MEDIA / "synthetic"
OUT = FIXTURES / "out"
ALL_SECTIONS = ["media", "frames", "clip", "faces", "ram", "tagging", "phash", "blur", "scenes", "cluster", "geocode"]

# Text prompts for tokenizer/text-tower parity: plain, multilingual, HTML
# entities, whitespace, emoji, very long (> context length), empty.
EXTRA_TEXTS = [
    "a dog in the snow",
    "Sam playing baseball",
    "beach",
    "Hund im Schnee",
    "東京の夜景",
    "un chat sur un canapé",
    "собака в снегу",
    "fish &amp; chips &lt;3",
    "&amp;amp; double escaped",
    "   lots   of\twhitespace \n here  ",
    "birthday party 🎉🎂",
    "UPPER Case Mixed",
    "a " + "very " * 120 + "long prompt",
    "",
]


def log(msg: str) -> None:
    print(f"[{time.strftime('%H:%M:%S')}] {msg}", flush=True)


def sha256(path: Path) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def write_json(path: Path, data: Any) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(data, indent=1, ensure_ascii=False, default=_json_default) + "\n", encoding="utf-8", newline="\n")


def _json_default(o):
    import numpy as np

    if isinstance(o, np.ndarray):
        return o.tolist()
    if isinstance(o, (np.floating, np.integer, np.bool_)):
        return o.item()
    if isinstance(o, Path):
        return o.as_posix()
    return str(o)


def save_npy(path: Path, array) -> None:
    import numpy as np

    path.parent.mkdir(parents=True, exist_ok=True)
    np.save(path, np.ascontiguousarray(array), allow_pickle=False)


# --------------------------------------------------------------------------- media
def build_media(db_path: Path, limit: int) -> list[dict]:
    """Choose real images from the profile and generate synthetic ones."""
    import numpy as np
    import piexif
    import pillow_heif
    from PIL import Image, ImageFilter

    con = sqlite3.connect(f"file:{db_path.as_posix()}?mode=ro", uri=True)
    try:
        face_rich = [r[0] for r in con.execute(
            "SELECT media_id FROM face GROUP BY media_id ORDER BY count(*) DESC, media_id LIMIT 30")]
        pngs = [r[0] for r in con.execute("SELECT id FROM media WHERE lower(path) LIKE '%.png' ORDER BY id LIMIT 15")]
        gifs = [r[0] for r in con.execute("SELECT id FROM media WHERE lower(path) LIKE '%.gif' ORDER BY id LIMIT 2")]
        all_ids = [r[0] for r in con.execute("SELECT id FROM media WHERE duration IS NULL ORDER BY id")]
        step = max(1, len(all_ids) // max(1, limit))
        spread = all_ids[::step][:limit]
        chosen = list(dict.fromkeys(face_rich + pngs + gifs + spread))
        rows = {r[0]: r[1:] for r in con.execute(
            f"SELECT id, path, width, height FROM media WHERE id IN ({','.join(map(str, chosen))})")}
        crops = con.execute(
            "SELECT f.id, m.path, f.bbox FROM face f JOIN media m ON m.id = f.media_id "
            "WHERE f.det_score IS NULL OR f.det_score >= 0.7 ORDER BY f.id LIMIT 12").fetchall()
    finally:
        con.close()

    items: list[dict] = []
    for mid in chosen:
        path, w, h = rows[mid]
        p = Path(path)
        if not p.is_file():
            log(f"  skip missing original {p}")
            continue
        items.append({"id": f"real_{mid}", "media_id": mid, "kind": "image", "path": str(p),
                      "source": "default profile original", "sha256": sha256(p)})
    log(f"  {len(items)} real images")

    if SYNTH.exists():
        shutil.rmtree(SYNTH)
    SYNTH.mkdir(parents=True)

    def add(name: str, kind: str, source: str) -> None:
        p = SYNTH / name
        items.append({"id": f"syn_{p.stem}", "kind": kind, "path": str(p), "source": source, "sha256": sha256(p)})

    # Base photo for derivatives: a face-rich landscape original, downsized.
    base_path = Path(rows[face_rich[0]][0]) if face_rich else Path(items[0]["path"])
    base = Image.open(base_path)
    base = base.convert("RGB")
    base.thumbnail((1600, 1600), Image.Resampling.LANCZOS)
    # EXIF orientation 1..8 (pixels stored rotated as the tag implies)
    transpose = {
        2: Image.Transpose.FLIP_LEFT_RIGHT, 3: Image.Transpose.ROTATE_180, 4: Image.Transpose.FLIP_TOP_BOTTOM,
        5: Image.Transpose.TRANSPOSE, 6: Image.Transpose.ROTATE_90, 7: Image.Transpose.TRANSVERSE,
        8: Image.Transpose.ROTATE_270,
    }
    for orientation in range(1, 9):
        stored = base if orientation == 1 else base.transpose(transpose[orientation])
        exif = piexif.dump({"0th": {piexif.ImageIFD.Orientation: orientation,
                                    piexif.ImageIFD.Make: b"PortFixture", piexif.ImageIFD.Model: b"Synthetic"},
                            "Exif": {piexif.ExifIFD.DateTimeOriginal: b"2021:06:15 14:30:00"}})
        stored.save(SYNTH / f"orientation_{orientation}.jpg", quality=92, exif=exif)
        add(f"orientation_{orientation}.jpg", "image", f"base photo, EXIF orientation {orientation}")
    # GPS-tagged JPEG
    gps = {piexif.GPSIFD.GPSLatitudeRef: b"N", piexif.GPSIFD.GPSLatitude: ((35, 1), (39, 1), (3108, 100)),
           piexif.GPSIFD.GPSLongitudeRef: b"E", piexif.GPSIFD.GPSLongitude: ((139, 1), (44, 1), (4344, 100))}
    base.save(SYNTH / "gps_tokyo.jpg", quality=90, exif=piexif.dump({"GPS": gps}))
    add("gps_tokyo.jpg", "image", "GPS EXIF (Tokyo Tower)")
    # PNG variants
    rgba = base.copy()
    alpha = Image.linear_gradient("L").resize(base.size)
    rgba.putalpha(alpha)
    rgba.save(SYNTH / "alpha_gradient.png")
    add("alpha_gradient.png", "image", "RGBA with gradient alpha")
    base.convert("P", palette=Image.Palette.ADAPTIVE, colors=64).save(SYNTH / "palette.png")
    add("palette.png", "image", "palette (P) PNG")
    gray16 = (np.asarray(base.convert("L"), dtype=np.uint16) * 257)
    Image.fromarray(gray16).save(SYNTH / "gray16.png")
    add("gray16.png", "image", "16-bit grayscale PNG")
    base.convert("L").save(SYNTH / "gray.jpg", quality=90)
    add("gray.jpg", "image", "grayscale JPEG")
    # HEIC
    pillow_heif.register_heif_opener()
    base.save(SYNTH / "photo.heic", quality=85)
    add("photo.heic", "image", "HEIC encoded with pillow-heif/x265")
    # Blur / exposure variants
    base.filter(ImageFilter.GaussianBlur(6)).save(SYNTH / "blurred.jpg", quality=92)
    add("blurred.jpg", "image", "gaussian blur r=6")
    Image.eval(base, lambda v: int((v / 255) ** 2.6 * 255)).save(SYNTH / "dark.jpg", quality=92)
    add("dark.jpg", "image", "gamma-darkened")
    # Geometry extremes
    base.resize((40, 30), Image.Resampling.LANCZOS).save(SYNTH / "tiny.jpg", quality=92)
    add("tiny.jpg", "image", "40x30")
    pano = base.resize((base.width * 3, base.height), Image.Resampling.BICUBIC)
    pano.crop((0, base.height // 3, pano.width, base.height // 3 + max(200, base.height // 4))).save(SYNTH / "panorama.jpg", quality=90)
    add("panorama.jpg", "image", "extreme aspect ratio")
    # Tight face crops: SCRFD padded-retry case
    for face_id, path, bbox_json in crops:
        try:
            x, y, w, h = json.loads(bbox_json)[:4]
            with Image.open(path) as src:
                from PIL import ImageOps
                src = ImageOps.exif_transpose(src).convert("RGB")
                # stored bboxes are in processing-frame coordinates: rescale
                scale = max(src.size) / 1280 if max(src.size) > 1280 else 1.0
                box = tuple(int(v * scale) for v in (x, y, x + w, y + h))
                src.crop(box).save(SYNTH / f"facecrop_{face_id}.jpg", quality=92)
            add(f"facecrop_{face_id}.jpg", "image", f"tight crop of face {face_id}")
        except Exception as exc:  # noqa: BLE001
            log(f"  face crop {face_id} failed: {exc}")
    # Animated GIF
    frames = [base.resize((320, 240)).rotate(a) for a in (0, 15, 30)]
    frames[0].save(SYNTH / "animated.gif", save_all=True, append_images=frames[1:], duration=200, loop=0)
    add("animated.gif", "image", "3-frame animated GIF")

    items.extend(build_videos([Path(rows[m][0]) for m in face_rich[:6] if Path(rows[m][0]).is_file()]))
    # User-provided RAW samples copied in by add_raw_samples.py (R14)
    from add_raw_samples import raw_items
    items.extend(raw_items())
    log(f"  {len(items)} media total")
    return items


def build_videos(photos: list[Path]) -> list[dict]:
    """Slideshow videos with hard cuts. 30 fps; scenes of 20 s = 600 frames
    (> the 500-frame minimum scene length); keyframe every 30 frames."""
    from app.ffmpeg import ensure_ffmpeg_available

    ffmpeg = ensure_ffmpeg_available()
    if not ffmpeg or len(photos) < 4:
        log("  no ffmpeg or not enough photos: skipping videos")
        return []
    items = []
    stills = SYNTH / "_stills"
    stills.mkdir(exist_ok=True)
    from PIL import Image, ImageOps

    for i, p in enumerate(photos):
        with Image.open(p) as im:
            im = ImageOps.exif_transpose(im).convert("RGB")
            im = ImageOps.pad(im, (1280, 720), color=(0, 0, 0))
            im.save(stills / f"{i}.png")

    def slideshow(name: str, count: int, seconds: float, codec: list[str], desc: str, with_audio: bool = False):
        inputs, filters = [], []
        for i in range(count):
            inputs += ["-loop", "1", "-t", str(seconds), "-framerate", "30", "-i", str(stills / f"{i % len(photos)}.png")]
            filters.append(f"[{i}:v]format=yuv420p,setsar=1[v{i}]")
        concat = "".join(f"[v{i}]" for i in range(count)) + f"concat=n={count}:v=1:a=0[out]"
        cmd = [str(ffmpeg), "-hide_banner", "-loglevel", "error", "-y", *inputs]
        if with_audio:
            cmd += ["-f", "lavfi", "-t", str(count * seconds), "-i", "sine=frequency=440:sample_rate=48000"]
        cmd += ["-filter_complex", ";".join(filters + [concat]), "-map", "[out]"]
        if with_audio:
            cmd += ["-map", f"{count}:a", "-c:a", "aac", "-shortest"]
        cmd += [*codec, "-r", "30", str(SYNTH / name)]
        subprocess.run(cmd, check=True)
        items.append({"id": f"syn_{Path(name).stem}", "kind": "video", "path": str(SYNTH / name),
                      "source": desc, "sha256": sha256(SYNTH / name)})

    x264 = ["-c:v", "libx264", "-preset", "veryfast", "-crf", "26", "-g", "30", "-pix_fmt", "yuv420p"]
    slideshow("cuts_h264.mp4", 4, 20, x264, "4 scenes x 20 s, h264, GOP 30, with audio", with_audio=True)
    slideshow("cuts_hevc.mkv", 4, 20, ["-c:v", "libx265", "-preset", "fast", "-crf", "28", "-x265-params", "keyint=30:min-keyint=30:log-level=error", "-pix_fmt", "yuv420p"], "4 scenes x 20 s, hevc in mkv")
    slideshow("short_h264.mp4", 2, 5, x264, "2 scenes x 5 s (too short for scene detection)")
    slideshow("sparse_keyframes.mp4", 4, 20, ["-c:v", "libx264", "-preset", "veryfast", "-crf", "26", "-g", "900", "-pix_fmt", "yuv420p"], "GOP 900: keyframes too sparse -> full-decode fallback")
    slideshow("cuts_vp9.webm", 3, 18, ["-c:v", "libvpx-vp9", "-b:v", "0", "-crf", "40", "-g", "30", "-deadline", "realtime", "-cpu-used", "8"], "3 scenes x 18 s, vp9 webm")
    shutil.rmtree(stills, ignore_errors=True)
    return items


# --------------------------------------------------------------------------- helpers
def images(manifest: list[dict]) -> list[dict]:
    return [m for m in manifest if m["kind"] == "image"]


def load_frames(manifest: list[dict]) -> dict[str, Any]:
    from app.frames import load_photo_scene

    scenes = {}
    for m in images(manifest):
        try:
            scenes[m["id"]] = load_photo_scene(Path(m["path"]))
        except Exception as exc:  # noqa: BLE001
            log(f"  load_photo_scene failed for {m['id']}: {exc}")
    return scenes


# --------------------------------------------------------------------------- sections
def dump_frames(manifest, scenes) -> None:
    import numpy as np
    from PIL import Image

    meta = {}
    for mid, sc in scenes.items():
        (OUT / "frames").mkdir(parents=True, exist_ok=True)
        Image.fromarray(sc.rgb).save(OUT / "frames" / f"{mid}.png", compress_level=3)
        meta[mid] = {
            "rgb_shape": list(sc.rgb.shape),
            "gray_shape": list(sc.gray.shape),
            "source_size": list(sc.image.size),
            "orientation": int(sc.image.getexif().get(274, 1)),
            "rgb_mean": float(np.asarray(sc.rgb, dtype=np.float64).mean()),
        }
    write_json(OUT / "frames" / "frames.json", meta)
    log(f"  frames: {len(meta)}")


def dump_clip(manifest, scenes, download_missing: bool) -> None:
    import numpy as np

    from app.clip_onnx import ClipEncoder, ensure_model_files
    from app.config import settings
    from app.config.schema import ClipModel
    from app.tagging import build_tag_vector_map  # noqa: F401  (prompt construction)
    from app.processors.auto_tagger import AutoTagger
    from app.tagging import tag_descriptions

    models_dir = Path(settings.general.models_dir)
    prompts: list[str] = []
    for tag in AutoTagger.default_tags:
        for d in tag_descriptions(tag, settings.tagging.tag_descriptions):
            prompts += [d, f"a photo of {d}", f"a photograph showing {d}"]
    texts = list(dict.fromkeys(prompts + EXTRA_TEXTS))
    ids = [mid for mid in scenes]
    for member in ClipModel:
        repo = member.hf_repo
        model_dir = models_dir / "clip" / repo.split("/")[-1]
        if not (model_dir / ".complete").exists() and not download_missing:
            log(f"  clip {member.model_name}: not downloaded, skipped (use --download-missing-clip)")
            continue
        model_dir = ensure_model_files(repo, models_dir)
        out = OUT / "clip" / member.model_name
        log(f"  clip {member.model_name}: loading (CPU)")
        enc = ClipEncoder(model_dir, prefer_gpu=False)
        pre = {mid: enc.preprocess(scenes[mid].rgb) for mid in ids}
        for mid in ids[:20]:
            save_npy(out / "preprocess" / f"{mid}.npy", pre[mid])
        embs = []
        for start in range(0, len(ids), 16):
            batch = np.stack([pre[m] for m in ids[start:start + 16]])
            embs.append(enc.encode_pixels(batch))
        save_npy(out / "image_embeddings.npy", np.concatenate(embs))
        from app.clip_onnx import _clean_text

        cleaned = [_clean_text(t) for t in texts]
        if not enc._is_hf_text:
            cleaned = [t.lower() for t in cleaned]
        tokens = [e.ids for e in enc._tokenizer.encode_batch(cleaned)]
        text_embs = np.concatenate([enc.encode_texts(texts[i:i + 64]) for i in range(0, len(texts), 64)])
        save_npy(out / "text_embeddings.npy", text_embs)
        write_json(out / "meta.json", {
            "model": member.model_name, "hf_repo": repo, "embedding_size": enc.embedding_size,
            "image_size": enc._image_size, "is_hf_text": enc._is_hf_text,
            "image_ids": ids, "preprocess_ids": ids[:20],
            "texts": texts, "cleaned_texts": cleaned, "token_ids": tokens,
            "visual_input": {"name": enc._visual_input.name, "shape": enc._visual_input.shape, "type": enc._visual_input.type},
            "textual_input": {"name": enc._textual_input.name, "shape": enc._textual_input.shape, "type": enc._textual_input.type},
        })
        log(f"  clip {member.model_name}: {len(ids)} images, {len(texts)} texts")
        del enc


def dump_faces(manifest, scenes) -> None:
    import cv2
    import numpy as np
    from insightface.utils import face_align

    from app.config import settings
    from app.config.schema import FaceDetectionModel
    from app.processors.faces import FaceProcessor

    min_conf = float(settings.face_recognition.face_recognition_min_confidence)
    for detector in (FaceDetectionModel.BUFFALO_L, FaceDetectionModel.BUFFALO_S):
        settings.face_recognition.face_detection_model = detector
        fp = FaceProcessor()
        fp.model = FaceProcessor._build_face_analysis(["CPUExecutionProvider"])
        fp.model.prepare(ctx_id=-1, det_size=(640, 640), det_thresh=min_conf)
        recognizer = fp.model.models["recognition"]
        out = OUT / "faces" / detector.value
        results = {}
        for mid, sc in scenes.items():
            rgb = sc.rgb
            bgr = cv2.cvtColor(rgb, cv2.COLOR_RGB2BGR)
            bboxes, kpss = fp.model.det_model.detect(bgr, max_num=0, metric="default")
            raw = {"bboxes": bboxes[:, :4], "scores": bboxes[:, 4], "kps": kpss if kpss is not None else []}
            per_face = []
            for i in range(len(bboxes)):
                if kpss is None:
                    break
                aligned = face_align.norm_crop(bgr, landmark=kpss[i], image_size=recognizer.input_size[0])
                feat = recognizer.get_feat([aligned]).flatten()
                feat_flip = recognizer.get_feat([aligned[:, ::-1]]).flatten()
                total = feat + feat_flip
                final = total / max(np.linalg.norm(total), 1e-12)
                if detector == FaceDetectionModel.BUFFALO_L:
                    save_npy(out / "aligned" / f"{mid}_{i}.npy", aligned)  # BGR uint8 112x112
                per_face.append({"feat": feat, "feat_flip": feat_flip, "final": final,
                                 "frontality": FaceProcessor._estimate_frontality(kpss[i])})
            # Full processor decision flow (detection part of FaceProcessor.process)
            faces = fp._analyze(rgb)
            padded_used = False
            if fp._needs_padded_retry(faces, *rgb.shape[:2]):
                padded_used = True
                faces = fp._merge_faces(faces, fp._detect_with_padding_fallback(rgb, mid))
            processed = []
            for f in faces:
                x1, y1, x2, y2 = map(int, f.bbox)
                crop = fp._crop_with_margin(rgb, [x1, y1, x2 - x1, y2 - y1], pad_pct=0.2)
                emb = np.asarray(f.embedding, dtype=np.float32)
                processed.append({
                    "bbox_xyxy": np.asarray(f.bbox, dtype=np.float32), "kps": f.kps, "det_score": float(f.det_score),
                    "frontality": FaceProcessor._estimate_frontality(f.kps),
                    "crop_shape": list(crop.shape[:2]),
                    "passes_conf": float(f.det_score) >= min_conf,
                    "passes_min_pixels": crop.shape[0] * crop.shape[1] >= settings.face_recognition.face_recognition_min_face_pixels,
                    "laplacian_var_64f": float(cv2.Laplacian(cv2.cvtColor(crop, cv2.COLOR_RGB2GRAY), cv2.CV_64F).var()),
                    "embedding_normalized": emb / max(np.linalg.norm(emb), 1e-12),
                })
            results[mid] = {"raw_detection": raw, "per_face": per_face, "padded_retry_used": padded_used, "processed": processed}
        write_json(out / "faces.json", {
            "detector": detector.value, "det_thresh": min_conf, "nms_thresh": fp.model.det_model.nms_thresh,
            "recognizer": {"input_mean": recognizer.input_mean, "input_std": recognizer.input_std,
                           "input_size": recognizer.input_size, "model_file": Path(recognizer.model_file).name},
            "det_model": {"input_mean": fp.model.det_model.input_mean, "input_std": fp.model.det_model.input_std,
                          "model_file": Path(fp.model.det_model.model_file).name,
                          "fmc": fp.model.det_model.fmc, "strides": fp.model.det_model._feat_stride_fpn,
                          "num_anchors": fp.model.det_model._num_anchors},
            "results": results,
        })
        n = sum(len(r["processed"]) for r in results.values())
        log(f"  faces {detector.value}: {len(results)} frames, {n} processed faces")
    settings.face_recognition.face_detection_model = FaceDetectionModel.BUFFALO_L


def dump_ram(manifest, scenes) -> None:
    import numpy as np

    from app.config import settings
    from app.ram_models import resolve_ram_model_path
    from app.ram_onnx import RamTagger

    log("  ram: resolving model (downloads ~0.9 GB on first run)")
    path = resolve_ram_model_path(settings.tagging.ram_model_path, Path(settings.general.models_dir))
    tagger = RamTagger(path, prefer_gpu=False)
    ids = list(scenes)
    rows = []
    for m in ids:
        predicted = tagger.predict(scenes[m].rgb, tagger.tags)
        rows.append(np.array([predicted[t] for t in tagger.tags], dtype=np.float32))
    scores = np.stack(rows)
    save_npy(OUT / "ram" / "scores.npy", scores)
    write_json(OUT / "ram" / "meta.json", {"signature": tagger.signature, "image_ids": ids, "n_tags": len(tagger.tags),
                                           "label_input_rank": tagger.label_input_rank})
    log(f"  ram: {len(ids)} images x {len(tagger.tags)} tags")


def dump_tagging(manifest, scenes) -> None:
    import numpy as np
    from sqlmodel import Session

    import app.database as db
    from app.config import settings
    from app.models import Media
    from app.processors.auto_tagger import AutoTagger
    from app.tagging import sanitize_custom_tag_list
    from app.tagging_features import make_tag_views, stored_vectors
    from app.tagging_service import TagDetector

    tags = sanitize_custom_tag_list(list(AutoTagger.default_tags) + list(settings.tagging.custom_tags))
    real = [m for m in images(manifest) if "media_id" in m and m["id"] in scenes]
    out = {}
    for backend in ("clip", "hybrid"):
        settings.tagging.backend = backend
        with Session(db.engine) as session:
            detector = TagDetector(tags, session)
            if backend == "clip":
                save_npy(OUT / "tagging" / "tag_matrix.npy", detector.matrix)
            preds = {}
            for m in real:
                media = session.get(Media, m["media_id"])
                if media is None or not media.embeddings_created:
                    continue
                result = detector.predict(media, session, [scenes[m["id"]]])
                preds[m["id"]] = {k: {"score": v.score, "threshold": v.threshold, "source": v.source, "matched": v.matched}
                                  for k, v in result.items()}
            session.rollback()
        out[backend] = {"signature": detector.signature, "thresholds": dict(zip(tags, detector.thresholds.tolist())), "predictions": preds}
        log(f"  tagging {backend}: {len(preds)} media")
    settings.tagging.backend = "clip"
    # Center mode scores the stored search embedding, not a fresh encoding.
    ids, rows = [], []
    with Session(db.engine) as session:
        for m in real:
            stored = stored_vectors(m["media_id"], session)
            if stored is not None and len(stored):
                ids.append(m["id"])
                rows.append(np.asarray(stored[0], dtype=np.float32))
    if rows:
        save_npy(OUT / "tagging" / "stored_embeddings.npy", np.stack(rows))
        write_json(OUT / "tagging" / "stored_embeddings.json", {"ids": ids})
    views = {}
    for mode in ("center", "full", "multi"):
        views[mode] = {mid: [list(v.size) for v in make_tag_views(sc.rgb, mode)] for mid, sc in list(scenes.items())[:40]}
    write_json(OUT / "tagging" / "tagging.json", {"tags": tags, "backends": out, "view_sizes": views})


def dump_phash(manifest) -> None:
    from app.phash import generate_perceptual_hash

    res = {}
    for m in manifest:
        kind = "video" if m["kind"] == "video" else "image"
        duration = None
        if kind == "video":
            from app.media_files import _ffprobe_json

            info = _ffprobe_json(Path(m["path"])) or {}
            duration = float(info.get("format", {}).get("duration") or 0) or None
        res[m["id"]] = generate_perceptual_hash(SimpleNamespace(path=m["path"], duration=duration), kind)
    write_json(OUT / "phash" / "phash.json", res)
    log(f"  phash: {len(res)}")


def dump_blur(manifest, scenes) -> None:
    import numpy as np

    from app.processors.blur import _laplacian_score

    res = {}
    for i, (mid, sc) in enumerate(scenes.items()):
        res[mid] = {"gray_shape": list(sc.gray.shape), "score_gray": _laplacian_score(sc.gray),
                    "score_frame_rgb": _laplacian_score(sc.rgb)}
        if i < 8:
            save_npy(OUT / "blur" / "gray" / f"{mid}.npy", sc.gray)
    write_json(OUT / "blur" / "blur.json", res)
    log(f"  blur: {len(res)}")


def dump_scenes(manifest) -> None:
    from scenedetect import HistogramDetector, SceneManager, open_video

    from app.frames import _SCENE_MIN_LEN_FRAMES, _detect_scenes_from_keyframes, _detect_video_scenes, _video_frame_info

    res = {}
    for m in (x for x in manifest if x["kind"] == "video"):
        path = Path(m["path"])
        from app.media_files import _ffprobe_json

        info = _ffprobe_json(path) or {}
        duration = float(info.get("format", {}).get("duration") or 0)
        media = SimpleNamespace(path=str(path), duration=duration)
        total, fps = _video_frame_info(path, media)
        key = _detect_scenes_from_keyframes(path, fps, duration)
        manager = SceneManager()
        manager.add_detector(HistogramDetector(threshold=0.2, min_scene_len=_SCENE_MIN_LEN_FRAMES))
        manager.detect_scenes(open_video(str(path)), frame_skip=2, show_progress=False)
        full = manager.get_scene_list()
        chosen = _detect_video_scenes(media, path)
        to_s = lambda scenes: None if scenes is None else [[a.get_seconds(), b.get_seconds()] for a, b in scenes]  # noqa: E731
        res[m["id"]] = {"duration": duration, "total_frames": total, "fps": fps, "keyframe_scenes": to_s(key),
                        "full_decode_scenes_frame_skip_2": to_s(full), "detect_video_scenes": to_s(chosen)}
    write_json(OUT / "scenes" / "scenes.json", res)
    log(f"  scenes: {len(res)} videos")


def dump_cluster(db_path: Path) -> None:
    import numpy as np
    from sqlalchemy import text
    from sqlmodel import Session

    import app.database as db
    import app.tasks.clustering_algorithms as ca
    from app.config import settings
    from app.vectors import vector_from_stored

    with Session(db.engine) as session:
        rows = session.exec(text("SELECT f.face_id, f.embedding, fa.person_id FROM face_embeddings f JOIN face fa ON fa.id = f.face_id ORDER BY f.face_id")).all()
    face_ids = [r[0] for r in rows]
    emb = np.stack([vector_from_stored(r[1]) for r in rows]).astype(np.float32)
    persons = [r[2] for r in rows]

    stable_hdbscan_mst_sort()  # F362
    captured: list = []
    original = ca.hdbscan.HDBSCAN

    class Capturing(original):  # type: ignore[misc, valid-type]
        def fit_predict(self, X, y=None):
            labels = super().fit_predict(X, y)
            # relative_validity_ (DBCV) needs pandas, which Omoide does not ship:
            # in production it raises and _cluster_embeddings_hdbscan falls back
            # to mean(non-noise probabilities) - noise ratio. Record which applied.
            try:
                validity = float(self.relative_validity_)
            except Exception:  # noqa: BLE001 - mirrors the app's own except
                validity = None
            captured.append({"params": {"min_cluster_size": self.min_cluster_size, "min_samples": self.min_samples,
                                        "cluster_selection_method": self.cluster_selection_method,
                                        "cluster_selection_epsilon": self.cluster_selection_epsilon},
                             "input": np.asarray(X), "labels": labels.copy(), "probabilities": self.probabilities_.copy(),
                             "relative_validity": validity})
            return labels

    def run_case(name: str, data: np.ndarray, ids: list[int]) -> None:
        captured.clear()
        ca.hdbscan.HDBSCAN = Capturing
        try:
            t0 = time.perf_counter()
            labels = ca._cluster_embeddings_hdbscan(data)
            elapsed = time.perf_counter() - t0
        finally:
            ca.hdbscan.HDBSCAN = original
        out = OUT / "cluster" / name
        save_npy(out / "embeddings.npy", data)
        save_npy(out / "pca_input.npy", captured[0]["input"] if captured else np.empty((0, 0)))
        for i, att in enumerate(captured):
            save_npy(out / f"attempt{i}_labels.npy", att["labels"])
            save_npy(out / f"attempt{i}_probabilities.npy", att["probabilities"])
        save_npy(out / "final_labels.npy", labels)
        meta = {"n": len(data), "dim": int(data.shape[1]), "elapsed_s": elapsed,
                "attempts": [{"params": a["params"], "relative_validity": a["relative_validity"]} for a in captured],
                "settings": {k: getattr(settings.face_recognition, k) for k in (
                    "person_min_face_count", "hdbscan_min_cluster_size", "hdbscan_min_samples",
                    "hdbscan_cluster_selection_method", "hdbscan_cluster_selection_epsilon", "hdbscan_min_membership_probability")}}
        if ids:
            np.random.seed(0)
            cw = ca._cluster_embeddings_chinese_whispers(face_ids=ids, embeddings=data)
            save_npy(out / "chinese_whispers_labels.npy", np.asarray(cw))
            meta["cw_settings"] = {k: getattr(settings.face_recognition, k) for k in ("cw_k_neighbors", "cw_threshold", "cw_iterations", "cw_min_member_similarity")}
        write_json(out / "meta.json", meta)
        log(f"  cluster {name}: n={len(data)} attempts={len(captured)} clusters={len(set(labels.tolist()) - {-1})} ({elapsed:.1f}s)")

    run_case("real_faces", emb, face_ids)
    write_json(OUT / "cluster" / "real_faces" / "ids.json", {"face_ids": face_ids, "person_ids": persons})
    rng = np.random.default_rng(1234)
    for n, k in ((200, 5), (2000, 20), (10000, 50)):
        centers = rng.normal(size=(k, 64))
        pts = centers[rng.integers(0, k, n)] + rng.normal(scale=0.35, size=(n, 64))
        pts /= np.linalg.norm(pts, axis=1, keepdims=True)
        run_case(f"synthetic_{n}", pts.astype(np.float32), [])

    # Person prototypes from the stored assignment
    protos = {}
    kmax = int(settings.face_recognition.person_matching_max_prototypes)
    for pid in sorted({p for p in persons if p is not None}):
        vecs = emb[[i for i, p in enumerate(persons) if p == pid]]
        vecs = vecs / np.maximum(np.linalg.norm(vecs, axis=1, keepdims=True), 1e-12)
        protos[str(pid)] = {"n": len(vecs), "prototypes": ca.compute_person_prototypes(vecs, kmax)}
    write_json(OUT / "cluster" / "prototypes.json", {"k": kmax, "persons": protos})
    log(f"  prototypes: {len(protos)} persons")


def dump_geocode(db_path: Path) -> None:
    import reverse_geocoder as rg

    con = sqlite3.connect(f"file:{db_path.as_posix()}?mode=ro", uri=True)
    try:
        coords = [(float(a), float(b)) for a, b in con.execute("SELECT lat, lon FROM exifdata WHERE lat IS NOT NULL AND lon IS NOT NULL ORDER BY media_id")]
    finally:
        con.close()
    coords += [(lat, lon) for lat in range(-60, 75, 15) for lon in range(-180, 180, 20)]
    coords += [(35.6586, 139.7454), (48.8584, 2.2945), (40.6892, -74.0445), (-33.8568, 151.2153), (0.0, 0.0), (89.9, 0.0)]
    results = rg.search(coords, mode=1, verbose=False)
    # "query" is the input; the result's own lat/lon are the matched city's.
    write_json(OUT / "geocode" / "geocode.json", [{"query": [c[0], c[1]], **dict(r)} for c, r in zip(coords, results)])
    log(f"  geocode: {len(coords)} coordinates")


def dump_versions() -> None:
    from app.config import settings

    pkgs = ["onnxruntime", "onnxruntime-directml", "insightface", "opencv-python", "pillow", "pillow-heif", "imagehash",
            "hdbscan", "scikit-learn", "scenedetect", "tokenizers", "numpy", "scipy", "reverse-geocoder", "rawpy", "networkx"]
    versions = {}
    for p in pkgs:
        try:
            versions[p] = md.version(p)
        except md.PackageNotFoundError:
            versions[p] = None
    write_json(OUT / "versions.json", {"python": sys.version, "packages": versions, "execution_provider": "CPUExecutionProvider",
                                       "settings": json.loads(settings.model_dump_json())})


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--sections", default=",".join(ALL_SECTIONS))
    parser.add_argument("--limit", type=int, default=100, help="evenly spread real images (plus face-rich/PNG picks)")
    parser.add_argument("--download-missing-clip", action="store_true", help="also download CLIP models not yet present")
    parser.add_argument("--keep", action="store_true")
    args = parser.parse_args()
    sections = [s.strip() for s in args.sections.split(",") if s.strip()]
    unknown = set(sections) - set(ALL_SECTIONS)
    if unknown:
        parser.error(f"unknown sections {unknown}")

    root, _profile = isolate_with_profile_copy()
    log(f"profile copy at {root}")
    try:
        import app.api  # noqa: F401
        from alembic import command
        from alembic.config import Config

        from app.config import settings
        from app.database import ensure_vec_tables

        assert_isolated(root)
        settings.processors.prefer_gpu = False
        cfg = Config(str(python_source_root() / "alembic.ini"))
        cfg.set_main_option("script_location", str(python_source_root() / "alembic"))
        command.upgrade(cfg, "head")
        ensure_vec_tables()
        db_path = Path(settings.general.database_dir) / "omoide.db"
        OUT.mkdir(parents=True, exist_ok=True)

        manifest_path = FIXTURES / "manifest.json"
        if "media" in sections or not manifest_path.exists():
            log("media: building manifest + synthetic media")
            manifest = build_media(db_path, args.limit)
            write_json(manifest_path, {"generated_by": "scripts/rust_port/dump_parity_fixtures.py", "items": manifest})
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))["items"]
        dump_versions()

        needs_frames = {"frames", "clip", "faces", "ram", "tagging", "blur"} & set(sections)
        scenes = {}
        if needs_frames:
            log("decoding frames (load_photo_scene)")
            scenes = load_frames(manifest)
        timings = {}
        for section in sections:
            if section == "media":
                continue
            log(f"section {section}")
            t0 = time.perf_counter()
            if section == "frames":
                dump_frames(manifest, scenes)
            elif section == "clip":
                dump_clip(manifest, scenes, args.download_missing_clip)
            elif section == "faces":
                dump_faces(manifest, scenes)
            elif section == "ram":
                dump_ram(manifest, scenes)
            elif section == "tagging":
                dump_tagging(manifest, scenes)
            elif section == "phash":
                dump_phash(manifest)
            elif section == "blur":
                dump_blur(manifest, scenes)
            elif section == "scenes":
                dump_scenes(manifest)
            elif section == "cluster":
                dump_cluster(db_path)
            elif section == "geocode":
                dump_geocode(db_path)
            timings[section] = round(time.perf_counter() - t0, 1)
        write_json(OUT / f"timings_{int(time.time())}.json", timings)
        log(f"done: {timings}")
    finally:
        logging.shutdown()
        try:
            from app.database import engine

            engine.dispose()
        except Exception:
            pass
        if args.keep:
            log(f"kept {root}")
        else:
            unlink_dirs(root)
            shutil.rmtree(root, ignore_errors=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
