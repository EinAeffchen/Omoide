# Rust port fixtures (generated, not committed)

Everything in this folder except this README is **gitignored**. The fixtures
contain file paths, person names and pictures from the development library, so
they must never be committed or published. Regenerate them locally.

All generators run on a **copy** of the default development profile
(`%APPDATA%\omoide`, never `M:` or the original Full profile) through
`scripts/rust_port/_isolate.py`:
- the profile's `config.yaml` and DB are copied into a temp dir
- media dirs are forced `read_only`; location/XMP file writes, auto-scan and the
  update check are disabled
- the models dir and thumbnails are directory junctions to the real ones, so
  missing models are downloaded once into the real models dir (as the app does)

The Python app left the repository at the cutover, so the generators run in an
environment built from the pinned v0.7.9 reference
(`scripts/rust_port/python_reference.py` extracts it to
`out/python-reference-v0.7.9`): `uv sync --frozen` in that folder, with
`UV_PROJECT_ENVIRONMENT` pointing wherever the environment should live. Use
that interpreter wherever the table says `.venv/Scripts/python` or
`uv run python`. The default profile's `config.yaml` must be readable by
PyYAML (F361).

Replacing an item: `real_1141` (F323) was replaced on 2026-12-14 by
`real_1144`, another original of the same camera and size from the default
profile; its manifest `source` records this. Only that entry changed, and
every generator that reads the manifest was rerun.

| Generator | Output | Plan task |
|---|---|---|
| `uv run python -W ignore scripts/rust_port/record_api.py` | `api/NNN_*.json` + `api/index.json` (request/response pairs; replay in file order; uploads recorded with their source file since P4-2) | P0-3 |
| `cargo run -p contract --release -- [--target rust\|python] [--record]` (`rust/tools/contract`) | `out/contract/<target>/` (`report.md`, `report.json`, `server.log`): the recordings replayed against the target on a fresh profile copy (`contract_profile.py`; the Python target is `contract_python_server.py`), with `rust/tools/contract/ignore.toml` listing what may differ. `--record` re-records first; re-record whenever the default profile changed | P4-2 |
| `uv run python -W ignore scripts/rust_port/dump_parity_fixtures.py` | `manifest.json`, `media/synthetic/`, `out/**` (reference outputs) | P0-5 |
| `.venv/Scripts/python -I -W ignore scripts/rust_port/dump_ffmpeg_fixtures.py` | `out/ffmpeg/ffmpeg.json` (ffmpeg path, encoder choice, ffprobe JSON of the manifest videos; needs `manifest.json`) | P3-1 |
| `.venv/Scripts/python -I -W ignore scripts/rust_port/dump_thumbnail_fixtures.py` | `out/thumbnails/` (`thumbnails.json`: per manifest item and 9 generated `extras/` images the Pillow mode, the `process_file` + `save_thumbnail_image` and `generate_thumbnail` results, a `fixed` block for the port's F90/F91 fixes, the `get_thumb_folder` rotation sequence; `<id>_scan.jpg`/`<id>_gen.jpg` bytes). Isolated; writes only into its temp profile |
| `.venv/Scripts/python -I -W ignore scripts/rust_port/dump_video_fixtures.py` | `out/video/` (`video.json`: frame info, full-decode scenes without frame skip, a `fixed` block (scene results with the port's bug fixes patched into Python, PLAN §16.1), `_split_by_frames`/`split_video` scenes, per-sample video hashes; `<id>_frames_<n>.npy` processing frames and `<id>_thumb_<n>.jpg` scene thumbnails; needs `manifest.json`) | P3-4 |
| `.venv/Scripts/python -I -W ignore scripts/rust_port/dump_exif_fixtures.py` | `out/exif/` (`exif.json`: per manifest item and generated `extras/` (16 piexif-crafted JPEG/PNG/WebP files, 4 MP4s with container tags) the `ExifData` record, a `fixed` record with the port's F94–F99 fixes patched into Python, and the taken date (`taken_fixed`: RAW from the container); needs `manifest.json`). Isolated | P3-5 |
| `.venv/Scripts/python -I -W ignore scripts/rust_port/dump_xmp_fixtures.py` | `out/xmp/xmp.json` (ElementTree round trips, `read_tree`, `values`, `coordinate`, `import_sidecar` sequences, `export_sidecar` bytes, RAW `update_exif_gps` sidecars, `link_derivatives`; sidecars get fixed mtimes so stamps match; exports with the F100 rating fix patched in). Isolated; temp folders only | P3-5 |
| `.venv/Scripts/python -I scripts/rust_port/add_raw_samples.py <file> ...` | Copies user-provided RAW files into `media/raw/` (originals only read) and lists everything there in `manifest.json` as `raw_*` items; `dump_parity_fixtures.py --sections media` keeps them. Then rerun `--sections frames,phash,blur`, `dump_phash_gray.py`, thumbnails, exif, raw | R14 |
| `.venv/Scripts/python -I -W ignore scripts/rust_port/dump_raw_fixtures.py` | `out/raw/raw.json` (per RAW item: rawpy `extract_thumb()` format/size/orientation and where LibRaw's embedded JPEG sits in the file: offset, length, sha256) | P3-5 |
| `.venv/Scripts/python -I -W ignore scripts/rust_port/dump_geotag_fixtures.py` | `out/geotag/` (`inputs/` copies, `python/` files after Python's `update_exif_gps`, `geotag.json`: GPS read back, tags Python lost, sidecar bytes of the F103 `fixed` reference for non-JPEG/WebP/PNG formats, `_write_block_reason` messages). Isolated; works on copies in temp folders | P3-5b |
| `.venv/Scripts/python -I -W ignore scripts/rust_port/dump_processing_fixtures.py` | `out/processing/` (`library/`: copies of the manifest media + `broken.jpg`, `truncated.jpg`, `corrupted.jpg` (junk after the scan) and a scanned-then-deleted `missing.jpg`; `config.yaml`; `scanned.db` after Python's scan; `<run>.db` and `<run>/thumbnails/` for `core` (exif, blur, embeddings), `full` (+ faces, CLIP tagging), `single_exif_force` and `for_media`; `processing.json` with task rows and timings). F85 patched in. Isolated profile, models dir linked; needs `manifest.json` and `out/exif/` | P3-6 |
| `.venv/Scripts/python -I -W ignore scripts/rust_port/dump_scan_fixtures.py` | `out/scan/` (`library/`: the manifest media plus edge cases (broken/truncated JPEGs, thumbnail-looking and hidden files, `notes.txt`, an unsettled `future.jpg`, XMP sidecars in both naming conventions, RAW derivatives); `staging/`: files moved in and out; `scan.json`: the reset and per-step operations, settings, task rows with failures, `media`/`exifdata`/`tag`/`mediataglink` rows and thumbnail SHA-256s after each of 5 steps (scan, cleanup + rescan, recovery, auto cleanup with and without grace), and `python_bugs` (F114's `TypeError`). Fixes F90/F91/F99/F114 patched in. The Rust test replays the steps in place and restores the library) | P3-7 |
| `.venv/Scripts/python -I -W ignore scripts/rust_port/dump_clustering_fixtures.py [--full]` | `out/clustering/` (`base.db`: the faces of `out/processing/faces.db` without exact duplicate embeddings; `clustering.json`: per algorithm (HDBSCAN, Chinese Whispers) the steps `initial` and `rerun` with their SQL ops, the task row and the person/face/centroid/relationship/link state after each run). With `--full`: a copy of the Full profile's database (SQLite backup from a read-only connection) with all faces unassigned, in `%TEMP%/omoide-port-full/` (base, labels, Python's assignments), and `full.json` with Python's `score_identification.py` scores. Needs `out/processing/` (`dump_processing_fixtures.py`) and, for `--full`, E:\Full | `rust/tools/parity/tests/clustering.rs` (`clustering_matches_python`, `full_identification_not_worse`) |
| `.venv/Scripts/python -I -W ignore scripts/rust_port/dump_duplicates_fixtures.py` | `out/duplicates/` (`base.db` = `out/processing/scanned.db`; `duplicates.json`: per step the settings, SQL ops, task row and resulting `phash`/groups/members/blacklist: `keep`, `keep_again`, `remove`, `blacklist`, `remove_smallest`, `delete` on the read-only processing library) | `rust/tools/parity/tests/duplicates.rs` |
| `.venv/Scripts/python -I -W ignore scripts/rust_port/dump_blur_fixtures.py` | `out/blur_scores/` (`base.db` without blur scores, `thumbnails/` for the even media ids, `blur.json`: task row and every `laplacian_score`) | `rust/tools/parity/tests/blur_scores.rs` |
| `.venv/Scripts/python -I -W ignore scripts/rust_port/dump_organize_fixtures.py` | `out/organize/` (`base.db`; `organize.json`: synthetic EXIF/time ops and per step (`geocode_batches`, `geocode`, `events`, `events_renamed`, `events_plain`) the task row, `exifdata` places, events and links) | `rust/tools/parity/tests/organize.rs` |
| `.venv/Scripts/python -I -W ignore scripts/rust_port/dump_conversion_fixtures.py` | `out/conversion/` (`library/`: ten small ffmpeg test videos; `base.db`; `conversion.json`: per step (`keep`, `keep_again`, `replace_readonly`, `replace`, `single`, `single_missing`) task row, failures, `converted/` and library listings with codecs, media rows; `{LIB}` placeholders). F129 patched | `rust/tools/parity/tests/conversion.rs` |
| `.venv/Scripts/python -I -W ignore scripts/rust_port/dump_backfill_fixtures.py` | `out/backfill/` (`base.db` = `out/processing/faces.db`; `backfill.json`: ops, task rows and face values for `quality` and `timestamps`; uses `out/processing/faces/thumbnails` and the real models). F130 patched | `rust/tools/parity/tests/backfill.rs` |
| `.venv/Scripts/python -I -W ignore scripts/rust_port/dump_export_fixtures.py` | `out/export/` (`library/` five photos, `dest_seed/`, `base.db` = `out/processing/faces.db`; `export.json`: ops and per step (`copy`, `move_readonly`, `move`, `empty`) task row, skips, destination/library listings and media rows; `{LIB}`/`{DEST}` placeholders) | `rust/tools/parity/tests/export.rs` |

`dump_parity_fixtures.py --sections a,b` runs single sections: `media, frames,
clip, faces, ram, tagging, phash, blur, scenes, cluster, geocode`. `media`
builds `manifest.json` and is reused by later runs. The Rust parity tests in
`rust/tools/parity` read `manifest.json` and `out/` and check the tolerances in
PLAN.md §10.2.

Recorded paths of the temp copy appear as `{{ROOT}}` in the API recordings.
Real media referenced by `manifest.json` stays in place (its `sha256` detects
changes); synthetic media lives in `media/synthetic/`.

All references are computed on the **CPU execution provider**.
