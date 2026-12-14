# Phase 7 validation

Run the beta against disposable copies before replacing the Python app. The
original profile is a read-only source for SQLite's online backup and file
copies. Neither backend is started on that source. Never use the M: drive.

Build an optimized backend (the development Windows toolchain uses a copied
dynamic ONNX Runtime):

```powershell
$nasm = python scripts/rust_port/ensure_nasm.py --offline
$env:PATH = "$nasm;$env:PATH"
cargo build --manifest-path rust/Cargo.toml --release -p omoide-server --features load-dynamic --locked --target-dir out/beta-build
.venv/Scripts/python.exe scripts/rust_port/beta.py --source <profile-directory> --server out/beta-build/release/omoide-server.exe --out out/beta-run
.venv/Scripts/python.exe scripts/rust_port/beta_models.py --beta out/beta-run --server out/beta-build/release/omoide-server.exe --models <cached-models-directory>
```

`beta.py` must receive a fresh output directory under workspace
`out/`. `beta_models.py` operates only on the copied import profiles and
requires every media path to resolve inside that beta's `sample-media/`.
Model caches are copied, with CPU inference selected for both backends.
No application modules are imported by either controller. The Python child
calls `_isolate` before importing the reference app.

`beta.py` checks every logical table except startup-managed task rows and
Alembic's revision marker. SQLite-vec shadow tables are represented by hashes
of their logical vectors. It compares row hashes after startup/API reads,
then checks persisted favorite and album/link changes through
Rust → Python → Rust. Favorite changes intentionally update the rating too;
the expected hash accounts for that one test edit. All other existing rows
and embeddings must remain identical. Database integrity is checked as well.

It copies a bounded sample of media and face thumbnails and retains every
stored thumbnail path. It does not regenerate the existing library. Fresh
import benchmarks use actual copied photos, separate empty databases,
alternating backend order, and median timing. API timings have a warm-up and
15 measured requests per route by default. These local reports include hashes
and counts; the profile copies and logs can contain personal information and
are ignored by Git.

`beta_models.py` runs EXIF, blur, CLIP and face processing on those copied
photos, warms model sessions explicitly, then measures three forced passes
per backend by default (`--repetitions`). It requires
all media embeddings, no media errors, and CLIP cosine ≥ 0.999 between the
backends. The warm processing throughput is the comparison gate. Initial
processing timings include different model initialization/prewarming paths
and are diagnostic only. This check does not claim RAM++ or native GPU
throughput coverage.

The frozen v0.7.9 source and release assets remain the rollback reference.
The source defaults now build Rust. Images are published only to ghcr.io (decision 2026-12-14); the Docker Hub image stays at the last Python release.

## Historical timestamp policy

The user confirmed on 2026-12-11 that Rust opened the original Full profile
once and that the historical Python timezone is unknown. Python's
`datetime.now()` defaults used the machine's local timezone when each record
was written; other Python paths already wrote UTC. Omoide had no separate
timezone setting for these defaults. Opening Full with Rust does not prove
which rows it changed, so neither a database-wide offset nor the machine's
current timezone can identify every historical record's original instant.

Preserve all existing stored timestamp values during beta and cutover.
Continue writing new Rust record timestamps in UTC, and keep capture/EXIF
times as their existing wall-clock values. Do not infer a historical timezone
from the current OS timezone, this chat's timezone, or apparent row ordering.
An optional correction would require reliable evidence of both the timezone
and which individual values need conversion, plus validation on a copy.

This resolves the migration policy without requiring the user to reconstruct
an unknown setting. Legacy local record times may still display with an
offset because the current API treats record timestamps as UTC. That remains
a documented historical-display limitation; preserving the original values
avoids permanently shifting dates that may already be UTC. The beta scripts
do not rewrite timestamps.

The native macOS check is being arranged by the user. Windows installer and
Linux build operation were confirmed by the user on 2026-12-11. The existing
R19/R20 hardware checks retain their stated scope.

## Observed on 2026-12-11

The Full copy contains 72,760 media, 107,420 faces, 2,137 people, 63,869 media
vectors, 107,420 face vectors and 16,192 scene vectors. All 25 tracked logical
tables stayed identical after both backends' startup/read checks. The
Rust/Python/Rust favorite and album/link round trip passed, and a subsequent
read-only comparison of the original Full profile found no changed table.
Manual timelines, tags/feedback, events, duplicate decisions, relationships
and existing vector bytes are included in these checks.

API median speedups ranged from 1.15x (similar media) to 17.11x (image lists).
Initial import and model timings failed the throughput gate. Profiling found
a Windows TurboJPEG build without NASM/SIMD and expensive scalar area-resize
rounding. JPEG builds now require SIMD; Windows helpers verify a pinned NASM
download. Runtime-detected SSE4.1 rounds four area samples at a time with the
same ties-to-even/saturating behavior; other CPUs retain the scalar fallback.

The final four alternating fresh imports of 32 accessible sampled photos
took median 0.850445 s in Python and 0.693540 s in Rust: **1.226x throughput**.
Three forced EXIF/blur/CLIP/face runs per backend after explicit warm-up took
median 81.487282 s in Python and 43.348226 s in Rust: **1.880x throughput**.
Host load varies between rounds; compare paired runs, not absolute times
across different benchmark rounds. These are CPU results on this machine.
Both produced 32 media vectors and 35 faces, identical face-box keys,
minimum CLIP cosine 1.0 and minimum ArcFace cosine 0.999999285.
Initial processing on already processed profiles does no useful work and
must not be used as a speed claim.

Numerical validation passes 56 ML unit tests, photo-frame parity, 152 exact
image hashes with identical luma planes, and 326 byte-identical thumbnails.
One old fixture original (`real_1141`) is missing. Validation used a separate
fixture copy omitting that item and adjusting only copied expected path
numbers; original fixtures and expected JPEG bytes were unchanged.

Local evidence under `out/beta-full-20261211/` includes `report.json`,
`source-preservation.json`, `scan-simd-report.json`, `models-report.json`,
`ml-unit-tests-simd.log` and `parity-validation-simd.log`. Profiles/logs remain
local because they contain personal data. P7-1 and P7-2 acceptance pass.

The local product cutover removes tracked Python/React application source
and PyInstaller packaging. Branding now lives under `rust/assets/brand`.
Untracked files, including the owner's calligraphy logo, are retained.
The original source is pinned at v0.7.9 by `python_reference.py`; parity and
rollback helpers resolve that ignored source after cutover. Root Docker and
Make targets now build/run Rust. Publication and P7-3 release completion
still require explicit approval for the GitHub push and validation of the
changed hosted build configuration. v0.7.10 is prepared locally. The user
is arranging the external macOS check separately under R20.

Post-cutover checks: frozen Python startup preserves all 25 logical tables
on the existing Full copy; OpenAPI export succeeds with 121 paths and 137
operations. Compose configuration and workflow syntax pass. On 2026-12-12
the default Dockerfile's BuildKit check passes with no warnings after
starting the local engine; hosted images now build that default Dockerfile.

Final local validation also passes 19 Python helper/safety tests, 56 ML
unit tests, three preview API integration tests, native release Clippy
(server/ML/contract and desktop), and the offline reference lockfile check.
This Windows machine uses the documented `load-dynamic` option because its
older MSVC cannot link the newer static ONNX Runtime prebuilt. Hosted
release runners validate the static runtime path separately.

The fresh v0.7.10 Linux amd64 image also builds from the root Dockerfile and
passes all 26 packaged smoke checks: Chrome release UI, PNG/HEIC/video scan
and previews, real CPU CLIP image/text inference, normalized vectors, API
writes, restart persistence, presentation-mode restrictions and auto-scan,
and the runtime healthcheck. Only disposable directories were mounted, and
the test container was removed. Local image manifest:
`sha256:d45b7473dda9679d417dcd5d3b28bb211b4d5b6e43219fbde19ed06e71e3a5d1`.
Report: `out/docker-smoke/linux-amd64-q9usl5s8/report.json`.
