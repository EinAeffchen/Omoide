"""ffmpeg discovery, hardware encoder choice and ffprobe output (P3-1 reference).

Writes `fixtures/out/ffmpeg/ffmpeg.json`:
- `ffmpeg`: what `ensure_ffmpeg_available()` returns (throwaway profile, so
  `general.ffmpeg_path` is unset: FFMPEG_PATH / PATH decide)
- `accel`: `get_ffmpeg_accel_config(True)` and `(False)`
- `encoders` / `hwaccels`: the parsed `-encoders` / `-hwaccels` sets
- `probe`: `_ffprobe_json(path)` for every video in `manifest.json`

Runs on a throwaway profile through `_isolate`; reads only the synthetic
fixture videos.

    .venv/Scripts/python -I scripts/rust_port/dump_ffmpeg_fixtures.py
"""
from __future__ import annotations

import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _isolate import REPO_ROOT, assert_isolated, isolate  # noqa: E402

FIXTURES = REPO_ROOT / "docs" / "rust-port" / "fixtures"
OUT = FIXTURES / "out" / "ffmpeg"


def main() -> None:
    root = isolate()
    # app.subprocess_helpers replaces subprocess.Popen with a function on
    # Windows (PLAN.md §16 F79); asyncio must be imported before that.
    import asyncio  # noqa: F401

    from app import accelerators
    from app.ffmpeg import ensure_ffmpeg_available
    from app.media_files import _ffprobe_json

    assert_isolated(root)
    ffmpeg = ensure_ffmpeg_available()
    query = ["-hide_banner", "-loglevel", "error"]
    encoders = accelerators._parse_ffmpeg_encoders(
        accelerators._run_ffmpeg_query(ffmpeg, [*query, "-encoders"])
    )
    hwaccels = accelerators._parse_ffmpeg_hwaccels(
        accelerators._run_ffmpeg_query(ffmpeg, [*query, "-hwaccels"])
    )

    def accel(prefer_gpu: bool) -> dict:
        cfg = accelerators.get_ffmpeg_accel_config(prefer_gpu)
        return {"hwaccel_args": list(cfg.hwaccel_args), "video_encoder": cfg.video_encoder}

    items = json.loads((FIXTURES / "manifest.json").read_text(encoding="utf-8"))["items"]
    probe = {
        item["id"]: _ffprobe_json(Path(item["path"]))
        for item in items
        if item["kind"] == "video"
    }
    OUT.mkdir(parents=True, exist_ok=True)
    out = {
        "ffmpeg": str(ffmpeg) if ffmpeg else None,
        "accel": {"gpu": accel(True), "cpu": accel(False)},
        "encoders": sorted(encoders),
        "hwaccels": sorted(hwaccels),
        "probe": probe,
    }
    (OUT / "ffmpeg.json").write_text(json.dumps(out, indent=1), encoding="utf-8")
    print(f"ffmpeg {out['ffmpeg']}, accel {out['accel']['gpu']}, {len(probe)} probes -> {OUT}")


if __name__ == "__main__":
    main()
