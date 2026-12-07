"""Video frames, scenes and per-sample video hashes (P3-4 reference).

Writes `fixtures/out/video/`:
- `video.json`, per manifest video:
  - `frame_info`: `_video_frame_info` (OpenCV frame count and fps)
  - `full_decode_scenes_frame_skip_0`: PySceneDetect HistogramDetector scenes
    without frame skipping (the `frame_skip=2` run is in `out/scenes`)
  - `split_by_frames` / `split_video`: the scenes `_split_by_frames` and
    `split_video` return (start, end, thumbnail file name, frame size)
  - `fixed`: the same scene results with the Rust port's bug fixes applied
    to Python (PLAN.md §16.1): F85, the detector's reference starts at
    frame 0 (`full_decode_scenes` for frame_skip 0 and 2,
    `detect_video_scenes`, `split_video`). F84 (no sample at the very end)
    changes no result, only skips a frame that never decodes
  - `phash_samples`: the timestamps `_generate_video_perceptual_hash` seeks
    to and the hash of each frame it reads
- `<id>_frames_<n>.npy`: the processing-size RGB frame of scene `n` of
  `split_by_frames`
- `<id>_thumb_<n>.jpg`: its scene thumbnail as `cv2.imwrite` wrote it

Runs on a throwaway profile through `_isolate` (thumbnails land in its
thumbnail folder); reads only the synthetic fixture videos.

    .venv/Scripts/python -I scripts/rust_port/dump_video_fixtures.py
"""
from __future__ import annotations

import json
import shutil
import sys
from pathlib import Path
from types import SimpleNamespace

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _isolate import REPO_ROOT, assert_isolated, isolate  # noqa: E402

FIXTURES = REPO_ROOT / "docs" / "rust-port" / "fixtures"
OUT = FIXTURES / "out" / "video"


def fixed_detector_class(base):
    """`HistogramDetector` with F85 fixed: `if not self._last_scene_cut`
    treats a cut at frame 0 as unset, so the reference moves to the next
    processed frame. Storing frame 0 as a truthy int keeps it."""

    class _Kept(int):
        def __bool__(self) -> bool:
            return True

    class FixedHistogramDetector(base):
        @property
        def _last_scene_cut(self):
            return self.__dict__.get("_cut")

        @_last_scene_cut.setter
        def _last_scene_cut(self, value):
            self.__dict__["_cut"] = None if value is None else _Kept(value)

    return FixedHistogramDetector


def main() -> None:
    root = isolate()
    # app.subprocess_helpers replaces subprocess.Popen with a function on
    # Windows (PLAN.md §16 F79); asyncio must be imported before that.
    import asyncio  # noqa: F401

    import cv2
    import imagehash
    import numpy as np
    from scenedetect import HistogramDetector, SceneManager, open_video

    from app import frames
    from app.config import settings
    from app.media_files import _ffprobe_json
    from app.thumbnails import _frame_to_image

    assert_isolated(root)
    items = json.loads((FIXTURES / "manifest.json").read_text(encoding="utf-8"))["items"]
    if OUT.exists():
        shutil.rmtree(OUT)
    OUT.mkdir(parents=True)

    def scene_rows(media_id: str, results, save_frames: bool) -> list:
        rows = []
        for n, (scene, rgb) in enumerate(results):
            thumb = settings.general.thumb_dir / scene.thumbnail_path
            rows.append({
                "start": scene.start_time,
                "end": scene.end_time,
                "thumbnail": Path(scene.thumbnail_path).name,
                "frame_size": [int(rgb.shape[1]), int(rgb.shape[0])],
            })
            if save_frames:
                np.save(OUT / f"{media_id}_frames_{n}.npy", np.ascontiguousarray(rgb))
                shutil.copyfile(thumb, OUT / f"{media_id}_thumb_{n}.jpg")
        return rows

    def phash_samples(path: Path, duration: float) -> dict:
        cap = cv2.VideoCapture(str(path))
        fps = float(cap.get(cv2.CAP_PROP_FPS) or 0.0)
        frame_count = int(cap.get(cv2.CAP_PROP_FRAME_COUNT) or 0)
        samples = min(8, frame_count) if frame_count else 8
        timestamps = np.linspace(0, max(duration - 1.0 / max(fps, 1.0), 0), max(samples, 1), endpoint=False).tolist()
        hashes = []
        for ts in timestamps:
            cap.set(cv2.CAP_PROP_POS_MSEC, ts * 1000.0)
            ok, frame = cap.read()
            hashes.append(str(imagehash.phash(_frame_to_image(frame))) if ok else None)
        cap.release()
        return {"timestamps": timestamps, "hashes": hashes}

    FixedDetector = fixed_detector_class(HistogramDetector)

    def full_decode(path: Path, detector_cls, frame_skip: int) -> list:
        manager = SceneManager()
        manager.add_detector(detector_cls(threshold=0.2, min_scene_len=frames._SCENE_MIN_LEN_FRAMES))
        manager.detect_scenes(open_video(str(path)), frame_skip=frame_skip, show_progress=False)
        return [[a.get_seconds(), b.get_seconds()] for a, b in manager.get_scene_list()]

    def to_s(scenes) -> list:
        return [[a.get_seconds(), b.get_seconds()] for a, b in scenes]

    res = {}
    for item in (x for x in items if x["kind"] == "video"):
        path = Path(item["path"])
        info = _ffprobe_json(path) or {}
        duration = float(info.get("format", {}).get("duration") or 0)
        media = SimpleNamespace(id=item["id"], path=str(path), duration=duration)
        total, fps = frames._video_frame_info(path, media)

        full0 = full_decode(path, HistogramDetector, 0)

        res[item["id"]] = {
            "duration": duration,
            "frame_info": {"total_frames": total, "fps": fps},
            "full_decode_scenes_frame_skip_0": full0,
            "split_by_frames": scene_rows(item["id"], frames._split_by_frames(media), True),
            "split_video": scene_rows(item["id"], frames.split_video(media, path), False),
            "phash_samples": phash_samples(path, duration),
        }
        frames.HistogramDetector = FixedDetector
        try:
            res[item["id"]]["fixed"] = {
                "full_decode_scenes": {str(k): full_decode(path, FixedDetector, k) for k in (0, 2)},
                "detect_video_scenes": to_s(frames._detect_video_scenes(media, path)),
                "split_video": scene_rows(item["id"], frames.split_video(media, path), False),
            }
        finally:
            frames.HistogramDetector = HistogramDetector
        print(f"{item['id']}: {len(res[item['id']]['split_by_frames'])} frame scenes, "
              f"{len(res[item['id']]['split_video'])} video scenes")
    settings_used = {
        "max_frames_per_video": settings.video.max_frames_per_video,
        "auto_scene_detection": settings.video.auto_scene_detection,
        "scene_detection_frame_skip": settings.video.scene_detection_frame_skip,
    }
    (OUT / "video.json").write_text(json.dumps({"settings": settings_used, "videos": res}, indent=1), encoding="utf-8")
    print(f"{len(res)} videos -> {OUT}")


if __name__ == "__main__":
    main()
