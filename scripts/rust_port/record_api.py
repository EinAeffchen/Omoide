"""Record request/response pairs of the Python API (Rust port plan task P0-3).

Runs the FastAPI app in-process (TestClient, no lifespan, no uvicorn) on a
COPY of the default development profile (see _isolate.isolate_with_profile_copy:
media dirs forced read-only, no file writes, models/thumbnails linked). Every
route in openapi.json gets at least one recording, except the ones in SKIPPED.

Output (gitignored, contains library paths/names): docs/rust-port/fixtures/api/
  NNN_<method>_<path-slug>.json  {"id", "phase", "request", "response"}; uploads are
                                 recorded as {filename, content_type, length, sha256, source}
  index.json                     summary: id, method, path, status, file, plus
                                 coverage of openapi operations and the skip list
Paths of the temp copy are replaced by "{{ROOT}}" so recordings are stable.

    uv run python -W ignore scripts/rust_port/record_api.py [--out DIR] [--keep]

The contract tool (rust/tools/contract) replays these against the Rust server on
another copy of the same profile; responses of later phases depend on earlier
mutations, so replay in file order.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import logging
import re
import shutil
import sqlite3
import sys
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any
from urllib.parse import quote

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _isolate import python_source_root, prepare_reference_static
from _isolate import REPO_ROOT, assert_isolated, isolate_with_profile_copy, unlink_dirs  # noqa: E402

DEFAULT_OUT = REPO_ROOT / "docs" / "rust-port" / "fixtures" / "api"
OPENAPI = REPO_ROOT / "docs" / "rust-port" / "openapi.json"

# Operations never called, with the reason (they act outside the profile copy).
SKIPPED: dict[str, str] = {
    "GET /api/config/pick-directory": "opens a native folder dialog",
    "POST /api/config/profiles/add": "edits bootstrap profiles; would switch away from the copy",
    "POST /api/config/profiles/create": "creates a new profile dir and switches to it",
    "POST /api/config/profiles/remove": "edits bootstrap profiles",
    "POST /api/config/profiles/switch": "switches the active data dir away from the copy",
    "POST /api/media/{media_id}/open-file": "launches a desktop application",
    "POST /api/media/{media_id}/open-folder": "launches the file explorer",
    "POST /api/media/{media_id}/open-tinge": "launches an external editor",
    "DELETE /api/media/{media_id}/file": "deletes an original file",
    "POST /api/media/{media_id}/xmp": "writes XMP into originals / sidecars",
    "POST /api/media/{media_id}/converter": "transcodes / may replace originals",
    "POST /api/tasks/scan": "would scan the real media dirs (long); launch shape covered by other task endpoints",
    "POST /api/tasks/process_media": "runs all processors over the library (long)",
    "POST /api/tasks/convert_videos": "transcodes videos",
    "POST /api/tasks/clean_missing_files": "covered by missing/* endpoints; marks files missing",
}


@dataclass
class Call:
    method: str
    path: str  # concrete path
    template: str  # openapi path template, for coverage
    phase: str
    query: dict[str, Any] = field(default_factory=dict)
    json_body: Any = None
    files: dict | None = None
    upload_paths: dict[str, Path] = field(default_factory=dict)  # field -> source file, for replays
    run_tasks: bool = False  # actually execute BackgroundTasks
    follow_cursor: bool = False
    note: str = ""


class Recorder:
    def __init__(self, client, out: Path, root: Path):
        self.client = client
        self.out = out
        self.root = root
        self.index: list[dict] = []
        self.counter = 0
        # Both JSON-escaped and plain spellings of the temp root.
        root_str = str(root)
        self.replacements = sorted(
            {
                root_str,
                root_str.replace("\\", "/"),
                json.dumps(root_str)[1:-1],
                quote(root_str.replace("\\", "/")),
            },
            key=len,
            reverse=True,
        )

    def _scrub(self, text: str) -> str:
        for r in self.replacements:
            text = text.replace(r, "{{ROOT}}")
        return text

    def run(self, call: Call) -> Any:
        import app.tasks.common as task_common

        original = task_common._run_task_guarded
        if not call.run_tasks:
            task_common._run_task_guarded = lambda *_a, **_k: None
        started = time.perf_counter()
        try:
            response = self.client.request(
                call.method,
                call.path,
                params=call.query or None,
                json=call.json_body,
                files=call.files,
            )
        finally:
            task_common._run_task_guarded = original
        elapsed_ms = round((time.perf_counter() - started) * 1000, 1)

        content_type = response.headers.get("content-type", "")
        body: dict[str, Any]
        parsed = None
        if "application/json" in content_type:
            try:
                parsed = response.json()
                body = {"kind": "json", "json": parsed}
            except ValueError:
                body = {"kind": "text", "text": response.text}
        elif content_type.startswith("text/"):
            body = {"kind": "text", "text": response.text}
        else:
            body = {
                "kind": "binary",
                "length": len(response.content),
                "sha256": hashlib.sha256(response.content).hexdigest(),
            }
        keep_headers = {
            k: v
            for k, v in response.headers.items()
            if k.lower() in ("content-type", "content-range", "accept-ranges", "cache-control", "content-disposition")
        }
        self.counter += 1
        slug = re.sub(r"[^A-Za-z0-9]+", "_", call.template.strip("/")).strip("_")[:80]
        name = f"{self.counter:03d}_{call.method.lower()}_{slug}.json"
        record = {
            "id": self.counter,
            "phase": call.phase,
            "note": call.note,
            "request": {
                "method": call.method,
                "path": call.path,
                "template": call.template,
                "query": call.query,
                "json": call.json_body,
                "files": (
                    {
                        name: {
                            "filename": spec[0],
                            "content_type": spec[2],
                            "length": len(spec[1]),
                            "sha256": hashlib.sha256(spec[1]).hexdigest(),
                            "source": str(call.upload_paths.get(name, "")),
                        }
                        for name, spec in sorted(call.files.items())
                    }
                    if call.files
                    else None
                ),
                "tasks_executed": call.run_tasks,
            },
            "response": {"status": response.status_code, "headers": keep_headers, "body": body},
            "elapsed_ms": elapsed_ms,
        }
        text = self._scrub(json.dumps(record, indent=2, ensure_ascii=False, sort_keys=False))
        (self.out / name).write_text(text + "\n", encoding="utf-8", newline="\n")
        self.index.append(
            {
                "id": self.counter,
                "file": name,
                "phase": call.phase,
                "method": call.method,
                "template": call.template,
                "path": self._scrub(call.path),
                "status": response.status_code,
                "elapsed_ms": elapsed_ms,
            }
        )
        flag = "" if response.status_code < 400 else "  <-- error"
        print(f"{self.counter:03d} {response.status_code} {call.method:6} {call.path[:90]}{flag}")

        if call.follow_cursor and isinstance(parsed, dict) and parsed.get("next_cursor"):
            self.run(
                Call(
                    call.method,
                    call.path,
                    call.template,
                    call.phase,
                    query={**call.query, "cursor": parsed["next_cursor"]},
                    note="cursor page 2",
                )
            )
        return parsed


def _one(con: sqlite3.Connection, sql: str, *args, default=None):
    row = con.execute(sql, args).fetchone()
    return row if row is not None else default


def sample_ids(db_path: Path) -> dict[str, Any]:
    con = sqlite3.connect(f"file:{db_path.as_posix()}?mode=ro", uri=True)
    try:
        s: dict[str, Any] = {}
        s["media_any"] = _one(con, "SELECT min(id) FROM media")[0]
        s["media_faces"] = (_one(con, "SELECT media_id FROM face WHERE person_id IS NOT NULL GROUP BY media_id ORDER BY count(*) DESC, media_id LIMIT 1") or [s["media_any"]])[0]
        s["media_geo"] = (_one(con, "SELECT media_id FROM exifdata WHERE lat IS NOT NULL ORDER BY media_id LIMIT 1") or [s["media_any"]])[0]
        s["media_delete"] = _one(con, "SELECT max(id) FROM media")[0]
        s["media_path"], s["media_thumb"] = _one(con, "SELECT path, thumbnail_path FROM media WHERE id=?", s["media_faces"])
        persons = [r[0] for r in con.execute("SELECT person_id FROM face WHERE person_id IS NOT NULL GROUP BY person_id ORDER BY count(*) DESC, person_id")]
        s["person_main"] = persons[0] if persons else 1
        s["person_second"] = persons[1] if len(persons) > 1 else s["person_main"]
        s["person_small"] = persons[-1] if persons else s["person_main"]
        s["person_small2"] = persons[-2] if len(persons) > 2 else s["person_small"]
        s["person_small3"] = persons[-3] if len(persons) > 3 else s["person_small"]
        s["person_faces"] = [r[0] for r in con.execute("SELECT id FROM face WHERE person_id=? ORDER BY id LIMIT 2", (s["person_main"],))]
        s["face_thumb"] = (_one(con, "SELECT thumbnail_path FROM face WHERE thumbnail_path IS NOT NULL ORDER BY id LIMIT 1") or [None])[0]
        s["orphan_faces"] = [r[0] for r in con.execute("SELECT id FROM face WHERE person_id IS NULL ORDER BY id LIMIT 4")]
        s["tag_id"], s["tag_media"] = _one(con, "SELECT tag_id, media_id FROM mediataglink ORDER BY tag_id, media_id LIMIT 1", default=(1, s["media_any"]))
        s["tag_name"] = (_one(con, "SELECT name FROM tag WHERE id=?", s["tag_id"]) or ["dog"])[0]
        s["camera"] = _one(con, "SELECT make, model FROM exifdata WHERE make IS NOT NULL GROUP BY make, model ORDER BY count(*) DESC LIMIT 1", default=(None, None))
        s["year"] = (_one(con, "SELECT strftime('%Y', created_at) FROM media GROUP BY 1 ORDER BY count(*) DESC LIMIT 1") or ["2020"])[0]
        s["mmdd"] = (_one(con, "SELECT strftime('%Y-%m-%d', created_at) FROM media ORDER BY created_at LIMIT 1") or ["2020-01-01"])[0]
        s["task_id"] = (_one(con, "SELECT id FROM processingtask ORDER BY created_at DESC LIMIT 1") or ["00000000-0000-0000-0000-000000000000"])[0]
        return s
    finally:
        con.close()


def refresh_ids(db_path: Path, s: dict) -> None:
    """IDs that only exist after the prep tasks (events, places, duplicates)."""
    con = sqlite3.connect(f"file:{db_path.as_posix()}?mode=ro", uri=True)
    try:
        s["event_id"] = (_one(con, "SELECT id FROM event ORDER BY id LIMIT 1") or [1])[0]
        s["city"], s["country"] = _one(con, "SELECT city, country FROM exifdata WHERE city IS NOT NULL GROUP BY city, country ORDER BY count(*) DESC LIMIT 1", default=("Tokyo", None))
        dup = _one(con, "SELECT group_id, min(media_id) FROM duplicatemedia GROUP BY group_id ORDER BY group_id LIMIT 1")
        s["dup_group"], s["dup_master"] = dup if dup else (1, s["media_any"])
        s["failed_task"] = (_one(con, "SELECT id FROM processingtask WHERE status='failed' ORDER BY created_at DESC LIMIT 1") or [s["task_id"]])[0]
        s["folder"] = str(Path(s["media_path"]).parent)
        s["media_noperson"] = (_one(con, "SELECT id FROM media WHERE id NOT IN (SELECT media_id FROM face) AND id NOT IN (SELECT media_id FROM personmedialink) ORDER BY id DESC LIMIT 1") or [s["media_delete"]])[0]
    finally:
        con.close()


def build_calls(s: dict, root: Path) -> list[Call]:
    C = Call
    calls: list[Call] = []
    add = calls.append

    # ---- phase "prep": real background work to populate events/places/duplicates
    for task in ("build_events", "geocode_places", "find_duplicates", "compute_blur_scores"):
        add(C("POST", f"/api/tasks/{task}", f"/api/tasks/{task}", "prep", run_tasks=True))
    return calls


def build_read_calls(s: dict) -> list[Call]:
    C = Call
    mid, pid = s["media_faces"], s["person_main"]
    calls: list[Call] = []
    add = calls.append
    P = "read"
    # media listings
    add(C("GET", "/api/media/", "/api/media/", P, follow_cursor=True))
    add(C("GET", "/api/media/", "/api/media/", P, query={"sort": "oldest", "limit": 5}, note="invalid sort -> 422"))
    add(C("GET", "/api/media/", "/api/media/", P, query={"sort": "latest", "limit": 5}, note="sort variant"))
    add(C("GET", "/api/media/", "/api/media/", P, query={"person_id": pid, "limit": 5}))
    add(C("GET", "/api/media/", "/api/media/", P, query={"tags": s["tag_name"], "limit": 5}))
    add(C("GET", "/api/media/", "/api/media/", P, query={"folder": s["folder"], "recursive": True, "limit": 5}))
    if s["camera"][0]:
        add(C("GET", "/api/media/", "/api/media/", P, query={"camera_make": s["camera"][0], "camera_model": s["camera"][1], "limit": 5}))
    add(C("GET", "/api/media/favorites", "/api/media/favorites", P))
    add(C("GET", "/api/media/images", "/api/media/images", P, query={"limit": 10}, follow_cursor=True))
    add(C("GET", "/api/media/videos", "/api/media/videos", P))
    add(C("GET", "/api/media/locations", "/api/media/locations", P))
    add(C("GET", "/api/media/locations", "/api/media/locations", P, query={"north": 60, "south": 20, "east": 150, "west": -10}))
    add(C("GET", "/api/media/folders", "/api/media/folders", P))
    add(C("GET", "/api/media/folders", "/api/media/folders", P, query={"parent": s["folder"], "preview_limit": 2}))
    add(C("GET", "/api/media/missing-geo", "/api/media/missing-geo", P, query={"limit": 5}, follow_cursor=True))
    add(C("GET", "/api/media/missing-geo/folders", "/api/media/missing-geo/folders", P))
    for m in sorted({mid, s["media_geo"], s["media_any"]}):
        add(C("GET", f"/api/media/{m}", "/api/media/{media_id}", P))
    add(C("GET", "/api/media/999999999", "/api/media/{media_id}", P, note="not found"))
    add(C("GET", f"/api/media/{mid}/get-similar", "/api/media/{media_id}/get-similar", P, query={"k": 5}))
    for proc in ("exif", "faces", "embedding_extractor", "blur", "auto_tagger"):
        add(C("GET", f"/api/media/{mid}/processors/{proc}", "/api/media/{media_id}/processors/{processor_name}", P))
    add(C("GET", f"/api/media/{mid}/scenes", "/api/media/{media_id}/scenes", P))
    add(C("GET", f"/api/media/{mid}/scenes.vtt", "/api/media/{media_id}/scenes.vtt", P))
    add(C("GET", f"/api/media/{mid}/stream", "/api/media/{media_id}/stream", P, note="image, no video in profile"))
    add(C("GET", f"/api/media/{mid}/converted", "/api/media/{media_id}/converted", P))
    # people / faces
    add(C("GET", "/api/person/", "/api/person/", P, follow_cursor=True))
    add(C("GET", "/api/person/", "/api/person/", P, query={"sort": "name", "limit": 5}, note="invalid sort -> 422"))
    for sort in ("name_asc", "appearances_asc", "newest"):
        add(C("GET", "/api/person/", "/api/person/", P, query={"sort": sort, "limit": 5}))
    add(C("GET", "/api/person/", "/api/person/", P, query={"name": "a", "limit": 5}))
    add(C("GET", f"/api/person/{pid}", "/api/person/{person_id}", P))
    add(C("GET", f"/api/person/{pid}/faces", "/api/person/{person_id}/faces", P, query={"limit": 5}, follow_cursor=True))
    add(C("GET", f"/api/person/{pid}/media-appearances", "/api/person/{person_id}/media-appearances", P, query={"limit": 5}, follow_cursor=True))
    add(C("GET", f"/api/person/{pid}/media-appearances", "/api/person/{person_id}/media-appearances", P, query={"with_person_ids": s["person_second"], "limit": 5}))
    add(C("GET", f"/api/person/{pid}/suggest-faces", "/api/person/{person_id}/suggest-faces", P, query={"limit": 5}, note="limit below minimum -> 422"))
    add(C("GET", f"/api/person/{pid}/suggest-faces", "/api/person/{person_id}/suggest-faces", P, query={"limit": 10}))
    add(C("GET", f"/api/person/{pid}/similarities", "/api/person/{person_id}/similarities", P))
    add(C("GET", f"/api/person/{pid}/relationships", "/api/person/{person_id}/relationships", P))
    add(C("GET", f"/api/person/{pid}/relationships", "/api/person/{person_id}/relationships", P, query={"depth": 2, "max_nodes": 10}))
    add(C("GET", f"/api/person/{pid}/timeline", "/api/person/{person_id}/timeline", P, query={"limit": 5}, follow_cursor=True))
    add(C("GET", "/api/faces/orphans", "/api/faces/orphans", P, query={"limit": 5}, follow_cursor=True))
    # tags
    add(C("GET", "/api/tags/", "/api/tags/", P, follow_cursor=True))
    add(C("GET", f"/api/tags/{s['tag_id']}", "/api/tags/{tag_id}", P))
    # search (loads the CLIP model)
    add(C("GET", "/api/search/combined", "/api/search/combined", P, query={"query": "a dog in the snow", "limit": 5}, follow_cursor=True))
    add(C("GET", "/api/search/combined", "/api/search/combined", P, query={"query": "beach", "limit": 5, "order_by": "date"}))
    add(C("GET", "/api/search/scenes", "/api/search/scenes", P, query={"query": "beach", "limit": 5}))
    add(C("GET", "/api/search/person", "/api/search/person", P, query={"query": "a", "limit": 5}))
    add(C("GET", "/api/search/tags", "/api/search/tags", P, query={"query": s["tag_name"], "limit": 5}))
    # review pages
    for path, q in (
        ("/api/blur", {"limit": 5}), ("/api/broken", {"limit": 5}), ("/api/lowresolution", {"limit": 5}),
        ("/api/noexifdate", {"limit": 5}), ("/api/nopersons", {"limit": 5}), ("/api/untagged", {"limit": 5}),
        ("/api/shortvideos", {"limit": 5}), ("/api/missing/", {"limit": 5}), ("/api/duplicates", {"limit": 5}),
    ):
        add(C("GET", path, path, P, query=q, follow_cursor=True))
    add(C("GET", "/api/nopersons", "/api/nopersons", P, query={"limit": 5, "scope": "all"}))
    add(C("GET", "/api/duplicates/stats", "/api/duplicates/stats", P))
    # memories / stats / organize
    add(C("GET", "/api/memories", "/api/memories", P))
    add(C("GET", "/api/memories", "/api/memories", P, query={"date": s["mmdd"], "per_year": 3}, note="wrong date format -> 422"))
    add(C("GET", "/api/memories", "/api/memories", P, query={"date": s["mmdd"][5:], "per_year": 3}))
    add(C("GET", "/api/memories/highlights/years", "/api/memories/highlights/years", P))
    add(C("GET", "/api/memories/highlights", "/api/memories/highlights", P, query={"year": s["year"], "limit": 5}))
    add(C("GET", "/api/stats", "/api/stats", P))
    add(C("GET", "/api/stats/cameras", "/api/stats/cameras", P))
    add(C("GET", "/api/albums", "/api/albums", P))
    add(C("GET", "/api/events", "/api/events", P, query={"limit": 5}, follow_cursor=True))
    add(C("GET", f"/api/events/{s['event_id']}", "/api/events/{event_id}", P))
    add(C("GET", f"/api/events/{s['event_id']}/media", "/api/events/{event_id}/media", P, query={"limit": 5}, follow_cursor=True))
    add(C("GET", "/api/places", "/api/places", P))
    add(C("GET", "/api/places/media", "/api/places/media", P, query={"city": s["city"], "country": s["country"], "limit": 5}))
    # tasks
    add(C("GET", "/api/tasks/active", "/api/tasks/active", P))
    add(C("GET", "/api/tasks/completed", "/api/tasks/completed", P))
    add(C("GET", f"/api/tasks/{s['task_id']}", "/api/tasks/{task_id}", P))
    add(C("GET", f"/api/tasks/{s['failed_task']}/failures", "/api/tasks/{task_id}/failures", P))
    # config / meta
    add(C("GET", "/api/config/", "/api/config/", P))
    add(C("GET", "/api/config/profiles", "/api/config/profiles", P))
    add(C("GET", "/api/config/profile-health", "/api/config/profile-health", P))
    add(C("GET", "/api/config/ram-model", "/api/config/ram-model", P))
    add(C("GET", "/api/version/update", "/api/version/update", P))
    # non-API routes (not in openapi)
    if s["media_thumb"]:
        add(C("GET", "/thumbnails/" + quote(s["media_thumb"].replace("\\", "/")), "/thumbnails/{file_path}", P))
    if s["face_thumb"]:
        add(C("GET", "/thumbnails/" + quote(s["face_thumb"].replace("\\", "/")), "/thumbnails/{file_path}", P, note="face thumbnail"))
    add(C("GET", "/thumbnails/..%2F..%2Fconfig.yaml", "/thumbnails/{file_path}", P, note="encoded path traversal must 404"))
    add(C("GET", "/originals/" + "/".join(quote(p, safe="") for p in s["media_path"].replace("\\", "/").split("/")), "/originals/{file_path}", P))
    add(C("GET", "/", "/{full_path}", P, note="SPA index with runtimeConfig"))
    add(C("GET", "/people/1", "/{full_path}", P, note="SPA deep link"))
    return calls


def build_write_calls(s: dict, root: Path, sample_jpg: Path) -> list[Call]:
    """Mutations, ordered so that most of them restore the state they change."""
    C = Call
    mid, pid = s["media_faces"], s["person_main"]
    calls: list[Call] = []
    add = calls.append
    P = "write"
    add(C("POST", "/api/search/by-image", "/api/search/by-image", P, query={"limit": 5},
          files={"file": (sample_jpg.name, sample_jpg.read_bytes(), "image/jpeg")}, upload_paths={"file": sample_jpg},
          note="read-only in presentation mode"))
    # favorites
    add(C("PATCH", f"/api/media/{mid}/favorite", "/api/media/{media_id}/favorite", P, json_body={"is_favorite": True}))
    add(C("GET", "/api/media/favorites", "/api/media/favorites", P))
    add(C("PATCH", f"/api/media/{mid}/favorite", "/api/media/{media_id}/favorite", P, json_body={"is_favorite": False}))
    add(C("PATCH", f"/api/person/{pid}/favorite", "/api/person/{person_id}/favorite", P, json_body={"is_favorite": True}))
    add(C("PATCH", f"/api/person/{pid}/favorite", "/api/person/{person_id}/favorite", P, json_body={"is_favorite": False}))
    # geolocation (DB only: file writes disabled + media dirs read-only in the copy)
    add(C("PATCH", f"/api/media/{s['media_any']}/geolocation", "/api/media/{media_id}/geolocation", P, json_body={"latitude": 35.6586, "longitude": 139.7454}))
    add(C("PATCH", f"/api/media/{s['media_any']}/geolocation", "/api/media/{media_id}/geolocation", P, json_body={"latitude": 123.0, "longitude": 0.0}, note="invalid latitude"))
    # albums
    album = len(calls)
    add(C("POST", "/api/albums", "/api/albums", P, json_body={"name": "Port fixture album", "description": "recorded"}))
    calls[album].note = "album create; id used by following calls"
    # (album id resolved at runtime, see main())
    # tags
    add(C("POST", "/api/tags/", "/api/tags/", P, json_body={"name": "port-fixture-tag"}))
    add(C("POST", "/api/tags/", "/api/tags/", P, json_body={"name": "port-fixture-tag"}, note="duplicate name"))
    # scenes on an image (manual scene API)
    add(C("POST", f"/api/media/{mid}/scenes", "/api/media/{media_id}/scenes", P, json_body={"start_time": 0.0, "end_time": 1.0, "description": "fixture"}))
    # person edits
    add(C("PATCH", f"/api/person/{pid}", "/api/person/{person_id}", P, json_body={"name": "Port Fixture Name"}))
    add(C("POST", f"/api/person/{pid}/profile_face/auto", "/api/person/{person_id}/profile_face/auto", P))
    add(C("POST", f"/api/person/{pid}/events", "/api/person/{person_id}/events", P, json_body={"title": "Birthday", "event_date": "2020-05-17", "recurrence": "yearly", "description": "fixture"}))
    # faces
    if s["person_faces"]:
        add(C("POST", "/api/faces/detach", "/api/faces/detach", P, json_body={"face_ids": s["person_faces"][:1]}))
        add(C("POST", "/api/faces/assign", "/api/faces/assign", P, json_body={"face_ids": s["person_faces"][:1], "person_id": pid}))
    if len(s["orphan_faces"]) >= 2:
        add(C("POST", "/api/faces/create_person", "/api/faces/create_person", P, json_body={"face_ids": s["orphan_faces"][:2], "name": "Fixture Person"}))
    add(C("POST", f"/api/person/{s['person_second']}/media", "/api/person/{person_id}/media", P, json_body={"media_id": s["media_any"]}))
    add(C("POST", f"/api/person/{s['person_second']}/media/{s['media_any']}/detach", "/api/person/{person_id}/media/{media_id}/detach", P))
    add(C("POST", f"/api/person/{pid}/export-media", "/api/person/{person_id}/export-media", P,
          json_body={"destination_path": str(root / "export"), "mode": "copy"}, note="local session; the destination does not exist -> 400"))
    # missing / broken (non-destructive)
    add(C("POST", "/api/missing/confirm", "/api/missing/confirm", P, json_body={"media_ids": [s["media_delete"]]}))
    add(C("POST", "/api/missing/reset", "/api/missing/reset", P, json_body={"media_ids": [s["media_delete"]]}))
    add(C("POST", "/api/broken/retry", "/api/broken/retry", P, json_body={"media_ids": [s["media_delete"]]}, note="profile has no broken media -> 404"))
    # tasks: launch responses only (work not executed), then inspect and cancel
    for task in ("cluster_persons", "backfill_face_timestamps", "backfill_face_quality"):
        add(C("POST", f"/api/tasks/{task}", f"/api/tasks/{task}", P, note="launch only, not executed"))
    add(C("POST", "/api/tasks/run_processor/blur", "/api/tasks/run_processor/{processor_name}", P, query={"force": False}, note="launch only"))
    add(C("POST", "/api/tasks/run_processors_for_media", "/api/tasks/run_processors_for_media", P, json_body={"media_ids": [mid], "processor_names": ["blur"]}, note="launch only"))
    add(C("GET", "/api/tasks/active", "/api/tasks/active", P))
    # config round-trip (writes config.yaml of the copy)
    add(C("POST", "/api/config/reload", "/api/config/reload", P))
    return calls


def build_destructive_calls(s: dict) -> list[Call]:
    C = Call
    P = "destructive"
    calls: list[Call] = []
    add = calls.append
    add(C("POST", f"/api/duplicates/resolve", "/api/duplicates/resolve", P, json_body={"action": "MARK_NOT_DUPLICATE", "group_id": s["dup_group"], "master_media_id": s["dup_master"]}))
    add(C("PATCH", f"/api/events/{s['event_id']}", "/api/events/{event_id}", P, json_body={"title": "Renamed event"}))
    add(C("GET", f"/api/events/{s['event_id']}", "/api/events/{event_id}", P, note="after rename"))
    add(C("POST", f"/api/events/{s['event_id']}/convert-to-album", "/api/events/{event_id}/convert-to-album", P, json_body={"name": "From event"}))
    add(C("POST", f"/api/person/{s['person_main']}/merge-similar", "/api/person/{person_id}/merge-similar", P))
    add(C("POST", f"/api/person/{s['person_main']}/merge-multiple", "/api/person/{person_id}/merge-multiple", P, json_body={"source_ids": [s["person_small2"]]}))
    add(C("POST", "/api/person/merge", "/api/person/merge", P, json_body={"source_id": s["person_small"], "target_id": s["person_main"]}))
    add(C("POST", "/api/person/bulk-delete", "/api/person/bulk-delete", P, json_body={"person_ids": [s["person_second"]]}))
    if len(s["orphan_faces"]) >= 4:
        add(C("DELETE", "/api/faces/", "/api/faces/", P, query={"face_ids": s["orphan_faces"][2:4]}))
    for path in ("/api/blur/resolve", "/api/lowresolution/resolve", "/api/noexifdate/resolve", "/api/untagged/resolve", "/api/shortvideos/resolve", "/api/broken/resolve"):
        add(C("POST", path, path, P, json_body={"action": "BLACKLIST_RECORDS", "media_ids": []}, note="empty selection"))
    add(C("POST", "/api/nopersons/resolve", "/api/nopersons/resolve", P, json_body={"action": "DELETE_RECORDS", "media_ids": [s["media_noperson"]]}))
    add(C("DELETE", f"/api/media/{s['media_delete'] - 1}", "/api/media/{media_id}", P))
    add(C("GET", f"/api/media/{s['media_delete'] - 1}", "/api/media/{media_id}", P, note="after delete"))
    return calls


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
    parser.add_argument("--keep", action="store_true", help="keep the temp profile copy for inspection")
    args = parser.parse_args()

    root, profile = isolate_with_profile_copy()
    print(f"Profile copy at {root}")
    try:
        import app.api  # noqa: F401  (import order avoids the app.tasks cycle)
        from alembic import command
        from alembic.config import Config
        from fastapi.testclient import TestClient

        from app.config import settings
        from app.database import ensure_vec_tables
        prepare_reference_static(root)
        from app.main import _cleanup_tasks_on_startup, app
        from app.processor_registry import load_processors

        assert_isolated(root)
        # What the lifespan does, minus scheduler / prewarm threads.
        cfg = Config(str(python_source_root() / "alembic.ini"))
        cfg.set_main_option("script_location", str(python_source_root() / "alembic"))
        command.upgrade(cfg, "head")
        ensure_vec_tables()
        load_processors()
        _cleanup_tasks_on_startup()

        # static_dir defaults to the cwd-relative "dist/assets"; serve the built
        # React app so the SPA fallback + runtimeConfig injection is recorded.
        if (python_source_root() / "frontend" / "dist" / "index.html").is_file():
            settings.general.static_dir = python_source_root() / "frontend" / "dist"
        db_path = Path(settings.general.database_dir) / "omoide.db"
        ids = sample_ids(db_path)
        if args.out.exists():
            shutil.rmtree(args.out)
        args.out.mkdir(parents=True)
        # A local session, like the desktop app and the contract tool's real
        # socket (is_local_request); TestClient's default host is "testclient".
        client = TestClient(app, raise_server_exceptions=False, client=("127.0.0.1", 50000))
        rec = Recorder(client, args.out, root)

        for call in build_calls(ids, root):
            rec.run(call)
        refresh_ids(db_path, ids)
        for call in build_read_calls(ids):
            rec.run(call)

        sample_jpg = Path(ids["media_path"])
        writes = build_write_calls(ids, root, sample_jpg)
        for call in writes:
            parsed = rec.run(call)
            if call.path == "/api/albums" and call.method == "POST" and isinstance(parsed, dict) and "id" in parsed:
                aid = parsed["id"]
                for c in (
                    Call("GET", f"/api/albums/{aid}", "/api/albums/{album_id}", "write"),
                    Call("PATCH", f"/api/albums/{aid}", "/api/albums/{album_id}", "write", json_body={"cover_media_id": ids["media_faces"]}, note="cover not in album -> 400"),
                    Call("POST", f"/api/albums/{aid}/media", "/api/albums/{album_id}/media", "write", json_body={"media_ids": [ids["media_faces"], ids["media_any"]]}),
                    Call("PATCH", f"/api/albums/{aid}", "/api/albums/{album_id}", "write", json_body={"name": "Renamed album", "cover_media_id": ids["media_faces"]}),
                    Call("GET", f"/api/albums/{aid}/media", "/api/albums/{album_id}/media", "write", query={"limit": 1}, follow_cursor=True),
                    Call("GET", "/api/albums", "/api/albums", "write"),
                    Call("DELETE", f"/api/albums/{aid}/media", "/api/albums/{album_id}/media", "write", json_body={"media_ids": [ids["media_any"]]}),
                    Call("DELETE", f"/api/albums/{aid}", "/api/albums/{album_id}", "write"),
                ):
                    rec.run(c)
            elif call.path == "/api/tags/" and call.method == "POST" and isinstance(parsed, dict) and "id" in parsed and not call.note:
                tid = parsed["id"]
                for c in (
                    Call("POST", f"/api/tags/media/{ids['media_faces']}/{tid}", "/api/tags/media/{media_id}/{tag_id}", "write"),
                    Call("POST", f"/api/tags/person/{ids['person_main']}/{tid}", "/api/tags/person/{person_id}/{tag_id}", "write"),
                    Call("GET", f"/api/tags/{tid}", "/api/tags/{tag_id}", "write"),
                    Call("DELETE", f"/api/tags/media/{ids['media_faces']}/{tid}", "/api/tags/media/{media_id}/{tag_id}", "write"),
                    Call("DELETE", f"/api/tags/person/{ids['person_main']}/{tid}", "/api/tags/person/{person_id}/{tag_id}", "write"),
                    Call("DELETE", f"/api/tags/{tid}", "/api/tags/{tag_id}", "write"),
                ):
                    rec.run(c)
            elif call.template == "/api/media/{media_id}/scenes" and isinstance(parsed, dict) and "id" in parsed:
                rec.run(Call("DELETE", f"/api/media/{ids['media_faces']}/scenes/{parsed['id']}", "/api/media/{media_id}/scenes/{scene_id}", "write"))
            elif call.template == "/api/person/{person_id}/events" and isinstance(parsed, dict) and "id" in parsed:
                eid, pid = parsed["id"], ids["person_main"]
                rec.run(Call("PUT", f"/api/person/{pid}/events/{eid}", "/api/person/{person_id}/events/{event_id}", "write", json_body={"title": "Birthday party"}))
                rec.run(Call("DELETE", f"/api/person/{pid}/events/{eid}", "/api/person/{person_id}/events/{event_id}", "write"))
            elif call.template.startswith("/api/tasks/") and call.method == "POST" and isinstance(parsed, dict) and parsed.get("id") and call.template == "/api/tasks/backfill_face_quality":
                rec.run(Call("GET", f"/api/tasks/{parsed['id']}", "/api/tasks/{task_id}", "write"))
                rec.run(Call("POST", f"/api/tasks/{parsed['id']}/cancel", "/api/tasks/{task_id}/cancel", "write"))
            elif call.template == "/api/config/reload":
                config = client.get("/api/config/").json()
                rec.run(Call("POST", "/api/config/", "/api/config/", "write", json_body={"settings": config, "acknowledge_media_dir_removals": False}, note="save current settings unchanged"))
        # Person rename back (keeps later recordings readable)
        rec.run(Call("PATCH", f"/api/person/{ids['person_main']}", "/api/person/{person_id}", "write", json_body={"name": None}, note="clear name"))
        for call in build_destructive_calls(ids):
            rec.run(call)
        rec.run(Call("DELETE", f"/api/person/{ids['person_small3']}", "/api/person/{person_id}", "destructive"))
        rec.run(Call("DELETE", f"/api/person/{ids['person_small2']}", "/api/person/{person_id}", "destructive", note="already merged -> 404"))

        # Coverage report against openapi.json
        spec = json.loads(OPENAPI.read_text(encoding="utf-8"))
        operations = {f"{m.upper()} {p}" for p, ops in spec["paths"].items() for m in ops}
        covered = {f"{e['method']} {e['template']}" for e in rec.index}
        missing = sorted(operations - covered - set(SKIPPED))
        index = {
            "generated_by": "scripts/rust_port/record_api.py",
            "source_profile": "default development profile (copy)",
            "alembic_head": (REPO_ROOT / "docs/rust-port/schema/HEAD").read_text().strip(),
            "sample_ids": {k: (v if not isinstance(v, str) else rec._scrub(v)) for k, v in ids.items()},
            "coverage": {
                "operations": len(operations),
                "recorded": len(operations & covered),
                "skipped": SKIPPED,
                "not_recorded": missing,
            },
            "recordings": rec.index,
        }
        (args.out / "index.json").write_text(
            json.dumps(index, indent=2, ensure_ascii=False, default=str) + "\n", encoding="utf-8", newline="\n"
        )
        errors = [e for e in rec.index if e["status"] >= 500]
        print(
            f"\n{len(rec.index)} recordings -> {args.out}\n"
            f"coverage: {len(operations & covered)}/{len(operations)} operations, "
            f"{len(SKIPPED)} skipped, not recorded: {missing or 'none'}\n"
            f"5xx responses: {len(errors)}"
        )
    finally:
        logging.shutdown()
        try:
            from app.database import engine

            engine.dispose()
        except Exception:
            pass
        if args.keep:
            print(f"kept {root}")
        else:
            unlink_dirs(root)
            shutil.rmtree(root, ignore_errors=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
