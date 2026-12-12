# Omoide web

Client-rendered Dioxus 0.7.10 and the axum REST API. P5-1 provides the shell,
router, runtime flags, theme and API services. P5-2 adds the shared UI kit and
interactive demo at `/_ui` (also linked in development navigation). P5-3 adds
Leaflet/G6 rendering islands with an API-backed demo at `/_interop`. P5-4
completes the shell task manager and shared task-completion subscriptions. P5-5
adds Home, Images, Videos and Favorites, home widgets and bulk selection actions.
P5-6 adds the media-detail viewer and editing tabs. P5-7 adds media/people/tag/scene
search and header image upload. P5-8 through P5-11 complete people, organize/maps, review, settings and stats.
P5-12 optimizes the release/large grids; P5-13 completes every-page and actual
CLIP smoke tests. Build and native integration work now follows in
[`PLAN.md`](../../../docs/rust-port/PLAN.md).

The interface supports English, German, Japanese and Spanish. Choose a language
in the header; it changes immediately and is remembered in this browser or
desktop webview. On first use, the first supported browser language is selected,
with English as the fallback. This preference also works in read-only mode and
does not change the library's server configuration.

Translations are bundled offline in `locales/de.json`, `ja.json` and `es.json`.
English source strings are catalog keys. Use `i18n::t`/`text` for interface text
and `i18n::tr` for templates with numbered placeholders, such as
`tr("People ({0})", &[("0", count.to_string())])`. Translate metadata when
rendering, and keep API keys, stored values and user content unchanged. Diagnostic
messages supplied by the server may remain in the server's language.

Run `python scripts/check_translations.py` from the repository root to check
catalog keys, placeholders and settings descriptions. After building the web
bundle, run `npm run test:i18n` in `tests/browser` for the localization interaction
checks. These use a disposable local server with read-only fixtures, without
opening a library profile. Set `OMOIDE_WEB_PUBLIC` to test another built bundle.

Use the pinned Rust toolchain and Dioxus CLI 0.7.11:

```sh
cargo install dioxus-cli --locked --version 0.7.11
cd rust/crates/omoide-web
dx serve --package omoide-web --platform web --base-path / --port 8080
```

The explicit package avoids a Dioxus CLI bug resolving this workspace's
`default-members` from a member directory. CLI 0.7.11 also prints an
"incompatible" version message for library 0.7.10, despite being a CLI-only
patch release; it still builds successfully. Keep both plan pins.

Run a backend on `127.0.0.1:8123` using a disposable profile or a profile copy
for testing (see the plan's data policy). `Dioxus.toml` proxies `/api/`, media
file routes and `/__omoide_runtime/` to it. Change the proxy URLs if your backend
uses another port. No API base URL is stored in the browser.

The backend must have an `index.html` in its `general.static_dir`: build this
app once with `dx build --package omoide-web --platform web` and set the
backend's `OMOIDE_GENERAL__STATIC_DIR` to the absolute
`rust/target/dx/omoide-web/debug/web/public` directory. During development the
frontend reads the JSON injected into the backend's SPA fallback through
`/__omoide_runtime/`. It never executes the fetched HTML. If configuration
cannot be loaded, the app shows an error with a retry button before mounting
the shell. Production reads `window.runtimeConfig` directly from its page.

Development uses `--base-path /` because `dx serve` mounts the app at its asset
base. Deployment uses the configured `/static` asset base while page routes
remain at `/` (an explicit `WebHistory` prefix keeps existing bookmarks).

```sh
python scripts/rust_port/build_web.py # from the repository root
```

The release helper cleans only the fixed generated public directory, uses the
`web-release` Cargo profile (size optimization, full LTO, aborting panics), runs
Dioxus/wasm-opt and checks the Brotli WASM against a 3 MB budget. Put the pinned
CLI, wasm-bindgen and Binaryen wasm-opt on PATH (or set DX). Add `--offline`
when dependencies are cached. It writes `release/web/size.json`. Native release
builds keep their throughput-oriented profile.

Point axum's `general.static_dir` at the resulting
`rust/target/dx/omoide-web/release/web/public` directory. The server mounts that
directory at `/static`, injects runtime flags into its `index.html`, and serves
page URLs through its SPA fallback. CSS, brand images, JavaScript and WASM all
stay under `/static`; no backend route changes are needed.

From `rust/`:

```sh
cargo test -p omoide-web --lib --locked
cargo check -p omoide-web --target wasm32-unknown-unknown --locked
cargo clippy -p omoide-web --target wasm32-unknown-unknown --locked -- -D warnings
```

`api::ApiClient` supports typed JSON responses, empty successful responses,
JSON/multipart bodies, repeated and explicitly empty query parameters,
`AbortSignal`, FastAPI error details and the presentation-mode write guard.
`api::media` starts the typed services with detail and image/video/favorite
cursor listings using `omoide-types`. `api::library` provides the home, folder,
camera, favorite and selection endpoints. Runtime settings live in context;
localStorage holds UI preferences such as `themeMode`, `mediaSortOrder` and
`otd_collapsed`, with legacy widget keys read only as a fallback.

The component kit lives in `src/ui/`: buttons and icons, controlled text/select/
switch/slider inputs, tabs and panels, removable chips, autocomplete, dialogs,
confirmation dialogs, drawers, popover menus, cards, badges, tooltips, skeletons,
progress indicators, snackbars/toasts and an infinite list. The shell uses the
same AppBar, modal Drawer, IconButton, Button and Chip components as the demo.

Form state and API requests belong to the page. Use `Choice` for select/menu/
tab/autocomplete options. `AutocompleteSelection` distinguishes an existing id
from a new name; tag-specific normalization and server search belong to TagAdder.
Mount `ToastProvider` above consumers and use `use_toasts().push(tone, message)`;
messages remain until dismissed. Keep Dialog/Drawer mounted, control `open`, and
handle `onclose`; native modal behavior plus keyboard wrapping provides focus
containment and return. `ConfirmDialog.loading` prevents closure and repeat
confirmation while a write is pending.

`InfiniteList` owns no data or cursor. Pass `item_count`, `has_more`, `loading`,
`error` and `onloadmore`; update these from your resource. Supply `cursor_key`
from the current cursor plus a reset generation when a page can be empty or
the list can restart with the same count. The sentinel uses Dioxus's built-in
`onvisible` IntersectionObserver and suppresses repeat requests for that key.
Errors pause automatic loading and expose a retry; Load more remains a keyboard
fallback. All controls support the shared light/dark palette and reduced motion.

The Chrome interaction checks are in `tests/browser`. Serve a built frontend
with an isolated Rust backend (default test URL `http://127.0.0.1:8136`), then:

```sh
cd rust/crates/omoide-web/tests/browser
npm ci
npm test
```

The runner uses installed **Google Chrome**, Playwright **1.62.1**, a temporary
browser profile, and local sample data. It tests nine interaction groups,
including modal focus/Escape/backdrop, menu and tab keyboard navigation,
autocomplete and tag creation, validation and native controls, notifications,
infinite loading/error/retry, theme persistence, reduced motion and a 390-pixel
viewport. Reports and dark/light/mobile screenshots go to
`out/web-smoke/p5-2/browser`. Override `OMOIDE_WEB_TEST_URL` or
`OMOIDE_WEB_TEST_OUTPUT` if needed; set `HEADED=1` for a visible Chrome test run.
An existing Playwright installation can be supplied as an ES module URL using
`PLAYWRIGHT_MODULE`.

The map/graph components are `interop::leaflet::LeafletMap` and
`interop::g6::RelationshipCanvas`. Pass shared `MediaLocation`/`RelationshipGraph`
DTOs, options and a `RendererEvent` handler. The map reports a debounced viewport,
media popup activation, map clicks and marker drags. Enable `editable` only in
writable flows; `selection` is controlled and the component never saves it.
Its clustering matches the React hook: 80-pixel projected grid, individual
markers at zoom 18, cluster activation fits bounds. `MapOptions::default()` uses
OpenStreetMap; `tile_url: None` works offline. Tile attribution is retained.

The graph supports weighted edges, labels, theme changes, drag/pan/zoom, hover
highlighting and person-click events. Nodes are capped at the configured limit
(maximum 500), preserving the root and removing dangling edges. This provides
the rendering boundary and a deterministic overview layout; the complete
PersonRelationshipGraph controls, clustering and weighted spring layout belong
to P5-8. Full map/geotagger pages and save workflows belong to P5-9. Both
components resize with their container; `fit_revision` requests a reset/fit.
An accessible list of people accompanies the demo's canvas.

The versioned Leaflet 1.9.4 and G6 5.0.51 distributions, licenses and checksums
live in `assets/vendor/`. They load lazily from the same origin, with a retry
on failure. Rust synchronously owns a JS handle before loading begins; dropping
it cancels late initialization, disconnects observers/listeners, clears timers,
detaches callbacks and destroys the renderer. G6 updates are serialized and
coalesced. Each instance owns its DOM surface so delayed disposal cannot remove
a replacement canvas. No user-provided names are inserted as HTML.

P5-3's separate Chrome suite requires an **empty isolated profile** at
`out/web-smoke/p5-3/appdata/omoide`, initialized by the Rust server. Set
`APPDATA` and `XDG_CONFIG_HOME` to the absolute `out/web-smoke/p5-3/appdata`
path before starting the server; clear inherited `OMOIDE_*`/`IS_DOCKER`
variables and disable `scan.auto_scan`, `tagging.auto_tagging` and
`processors.image_embedding_processor_active`. Enable people and point
`general.static_dir` at the built frontend as above. Keep port 8136 (or supply
`OMOIDE_WEB_TEST_URL`). Then, from the repository root:

```sh
python rust/crates/omoide-web/tests/browser/seed-interop.py
cd rust/crates/omoide-web/tests/browser
npm ci
npm run test:interop
```

The seed refuses nonempty media/person tables and writes only the fixed
disposable path. The suite uses real Rust API responses for three media and
three people, with Unicode thumbnail paths and literal HTML in a person's
name. Only public map tiles are stubbed for reliable offline tests. Eight
groups cover lazy loading, clusters/popups, viewport queries, editor callbacks,
graph events/filtering/empty data, responsive themes, navigation/unmount,
library-load retry and initialization cancellation/node limits. Reports and
screenshots go to `out/web-smoke/p5-3/browser`; the same environment overrides
and `HEADED=1` apply.

The header's Tasks & Processing button opens the right drawer. `tasks::TaskEventsProvider`
owns one serialized poller for `/api/tasks/active` and `/completed`, shared by all
subscribers. It polls every two seconds while visible, pauses requests while
hidden, resumes on visibility changes and backs off to 30 seconds after errors.
`use_task_events(enabled)` subscribes for the component's lifetime; use
`events.snapshot.read().version(&["scan", "run_processor"])` to refresh page data
after relevant jobs finish. The first completed snapshot is a baseline; later
snapshots also detect jobs that start and finish between active polls.

The panel supports the React job/processor actions, force reprocessing, active
counts, pending/running cancellation, merge/clustering progress, stalled/indexing
fallbacks, readable steps/filenames and retryable failure details. Mutation guards
remain held through the following status refresh. Presentation mode hides controls
and starts no header subscription. The existing session key
`smol_lastSeenScanTaskId` suppresses repeat scan notices after successful failure
retrieval; failed reads can be retried. The library integrates header selection;
image-search actions follow with the search pages in P5-7. Presentation-mode
library pages still subscribe to task reads so automatic imports can be noticed.

For the task suite, use the isolated server setup above with **p5-4** in place of
p5-3, no media directories and `--contract`. From `tests/browser`, run
`npm run test:tasks`. The runner verifies the server's `general.data_dir` before
any task writes and resets only the fixed disposable profile's task fixture.
Build the current backend first; a stale executable can serve the SPA fallback
for routes implemented since that binary was built, and the config safety check
will refuse to proceed.
`task-fixture.py` manages synthetic task rows without importing Python `app`.
Browser requests supply the contract header so heavyweight jobs are not executed.
Launch/cancel/poll APIs use the real Rust server; merge progress and failure bodies
are explicitly stubbed for UI scenarios, including failed-detail retries and HTML
escaping. Eight groups cover behavior, polling/backoff/visibility, session storage,
read-only/people flags, modal focus, navigation and mobile layout. Reports and
screenshots go to `out/web-smoke/p5-4/browser`.

The library components live in `src/library/`. `LibraryProvider` stays above the
router and owns selection, favorite overrides, list caches and media navigation
context. `CursorMediaGrid` caches pages and scroll positions by collection, sort,
folder and camera. Query changes mount a keyed grid; scope cancellation and reset
generations discard stale requests. Pagination keeps loaded items on errors,
deduplicates IDs and detects repeated cursors. Completed scan/process jobs offer
a refresh. Square cards support lazy thumbnails, muted video hover previews,
GIF meme mode, drag payloads and keyboard selection. Selection preserves click
order; album and processor dialogs guard writes and show retryable errors.
After an album is created, a failed add retries against that album.

Home preserves folder/camera/sort query URLs and renders the six existing widget
types in configured order. Widget settings come from `general.home_widgets`;
`home_widgets_v1` and `otd_enabled` are fallback reads only. Full widget editing
remains with Configuration (P5-11). Album/highlight/statistic links lead to their
later page ports. Media links open the P5-6 detail modal.

For the library suite, initialize an **empty isolated profile** at
`out/web-smoke/p5-5/appdata/omoide` using the server setup above, with no media
directories and `--contract`. Enable people and all six `general.home_widgets`
entries (`on_this_day`, `recent_media`, `favorites_strip`, `highlights_strip`,
`albums_preview`, `statistics_snapshot`). Stop the server, ensure ffmpeg is on
PATH, seed the profile, then restart the server on port 8136:

```sh
python rust/crates/omoide-web/tests/browser/library-fixture.py seed
cd rust/crates/omoide-web/tests/browser
npm run test:library
```

The seed refuses nonempty media and writes only the fixed disposable path. It
uses SQLite and the Python standard library without importing `app`: 125 media,
SVG thumbnails, a GIF, short generated videos, camera/folder metadata and an
album. Chrome verifies the server data directory before writes. Ten groups cover
paging/cache/scroll, sorting, favorites, keyboard selection, real album/processor
requests, partial album failure recovery, widgets, Unicode folder/camera queries,
stale responses, retry, hover/drag/fallback, completion refresh and mobile/read-only
layouts. Successful responses use the Rust API; only error/stale-response cases
are intercepted. The task contract header suppresses heavyweight execution.
Reports and screenshots go to `out/web-smoke/p5-5/browser`; the same environment
overrides and `HEADED=1` apply.

Media detail lives in `src/detail/` with typed actions in `api::detail`. It uses
the shared native Dialog with a wide desktop layout and a full-screen mobile
layout. Media IDs key the route's resources; reads are aborted on navigation.
Library navigation supplies previous/next IDs and the return route. Keyboard
arrows and horizontal swipes browse media; fields, tabs, video controls and the
lightbox isolate their own keys. Similar media retains the original return route.
The image lightbox supports cursor-centered wheel zoom, buttons, keyboard pan,
mouse dragging and touch pinch/pan, with nested modal focus return.

Native video playback includes poster activation, saved `smol.video.volume`,
`?t=` seeks, scene/face seeks and a WebVTT thumbnail timeline. Existing converted
copies take precedence; unsupported formats offer or automatically use the Rust
conversion stream according to the runtime flag. Streaming seeks restart at the
requested offset; failures expose retry. Fullscreen includes the custom controls.
Conversion requires an explicit keep/replace choice and replacement acknowledgement.
Its own cancellable poller stops on every terminal status and refreshes detail
after success. Other completed processor tasks also refresh detail.

Tabs load similar media, EXIF, tag search/editing, detected people/unassigned faces,
scenes and processors on demand. Person/face actions support search, assignment,
creation, deletion, detachment and manual media attachment. Tag creation normalizes
names and keeps a created tag for assignment retries. Scene validation rejects
invalid or out-of-duration ranges before writing. Favorites patch shared library
state; confirmed deletion removes cached items only after server success. Header
errors and action status remain visible inside the native modal. Presentation
mode hides writes, and the people flag removes the people tab. Desktop file/folder
and Tinge actions remain gated by backend capabilities; actual OS checks are P6-3.

For `npm run test:detail`, initialize an empty **p5-6** profile as above, disable
auto-scan, auto-tagging and all processors, enable people and keep `--contract`.
Configure exactly one writable media directory: the absolute
`out/web-smoke/p5-6/appdata/omoide/fixture-media` path. The runner verifies both
this path and `data_dir` before writes. Stop the server, then seed from the repo:

```sh
.venv/Scripts/python.exe rust/crates/omoide-web/tests/browser/detail-fixture.py seed
```

On Unix use `.venv/bin/python`. The fixture requires ffmpeg on PATH and the
reference environment's `sqlite_vec` package. It generates 30 synthetic originals,
including a playable MP4, an unsupported AVI and a GIF, plus tags, faces, EXIF,
scenes and deterministic similarity vectors using the initialized DB's dimension.
It refuses nonempty media, saves its own row snapshot and restores only this fixed
profile for repeat runs. Restart the server on port 8136, then from `tests/browser`:

```sh
npm run test:detail
```

Twelve Chrome groups cover the viewer, navigation/cache, lightbox, EXIF/similarity,
favorites/errors, tags, face/person edits, real playback/streaming/seek/retry,
scene create/delete/filtering, conversion guards/completion/failure, processors,
XMP export, record/file deletion, missing/error detail and mobile/read-only flags.
Successful APIs and media/stream responses are real; transient failures and runtime
flags are injected. Every API request carries the task-suppression contract header,
including scene creation and conversion endpoints. Reports/screenshots go to
`out/web-smoke/p5-6/browser`. Native WebViews and installed-app launching remain
P6-3 checks.

Search lives in `src/search/` and `api::search`. `SearchProvider` keeps typed
category/query/order caches, first-page matched people, local result filters,
scroll positions, person favorite overrides and uploaded-image result lists.
The combined endpoint's generated arrays are untyped; the web adapter decodes
them into shared `PersonRead` and `MediaPreview` DTOs. Scene results retain their
scene IDs, so multiple matches from one video remain distinct. Scene links carry
`t` and the loaded video navigation context into media detail. Shared result cards
are exported for the following people/organize ports.

Results load 30 items per cursor, deduplicate IDs, retain loaded pages on errors
and reject stalled cursors. Changed queries/sorts mount keyed scopes; cancelled
reads and reset generations reject stale responses. Back navigation restores the
cache/filter/scroll; submitting a query explicitly refreshes it. Tags refetch on
entry, and tag edits/processor completions refresh affected media/tag results.
Detail deletion removes media and scene hits from search/image caches after the
server confirms success. `searchOrderBy` and `peopleThumbSize` retain their existing
localStorage UI preferences. Person favorites and confirmed tag deletion have
write guards and visible retryable errors. Disabled people features hide the
matched strip and direct people searches.

Header image search sends a native file as multipart `file`, with no manually set
Content-Type. Loading/warmup, cancel and errors remain visible; cancellation and
navigation abort obsolete uploads. Resetting the file input permits choosing the
same image again. Results stay in memory under an opaque `image` query token;
refreshing or sharing that URL asks for the image again instead of accidentally
running a text search for "Image Search". No uploaded bytes enter localStorage.
Presentation mode permits this read-only POST and hides mutation controls.

For `npm run test:search`, initialize an empty **p5-7** disposable profile as above
with no media directories, people enabled, auto-scan/auto-tagging/all processors
disabled and `--contract`. Stop the server and seed from the repository root:

```sh
.venv/Scripts/python.exe rust/crates/omoide-web/tests/browser/search-fixture.py seed
```

On Unix use `.venv/bin/python`. ffmpeg must be on PATH. The fixture refuses nonempty
media and creates 80 originals/thumbnails, 65 people, 65 tags, two scenes and an
upload image. Its reset touches only the fixed profile's tag links, favorites and
task fixture. Restart the server on port 8136, then run from `tests/browser`:

```sh
npm run test:search
```

The runner checks `data_dir` and empty `media_dirs` before writes and uses Chrome
with a temporary profile. Eleven groups cover query encoding/header sync, paging,
filters/cache, sorting/repeated queries, people/favorites/sizes, tag collage and
delete retry, scene deep links/playback, errors/stale requests, warmup/task refresh,
multipart/image-state recovery, cancellation/repeat selection and mobile/read-only
flags. Filename/person-only combined searches, people/tags, favorite/delete APIs,
media playback and corrupt-image upload rejection use the actual Rust server.
Semantic text/scene/image successes use contract-shaped fixtures assembled from
real profile DTOs; this suite does **not** run CLIP inference. Backend search/ML
parity remains P4-4/Phase 2, and whole-app testing remains P5-13. Reports and
screenshots go to `out/web-smoke/p5-7/browser`; the usual environment overrides apply.


For `npm run test:people`, use a new **p5-8** disposable profile with the same
empty media_dirs, disabled processors/auto-scan and `--contract` setup. Seed its
empty DB using `.venv/Scripts/python.exe rust/crates/omoide-web/tests/browser/people-fixture.py seed`
from the repository root, then serve it on port 8136 and run from `tests/browser`.
The fixture needs ffmpeg and sqlite-vec in the Python environment. It creates
80 media, 65 people, confirmed/orphan video faces, tags, timeline events,
relationship rows and deterministic 512-dimensional vectors. Reset touches only
that fixed profile; no app imports or inference. Thirteen Chrome groups cover
list/selection/paging, profile edits, filters/unmatch, face curation, real vector
suggestions/similarities, merge, graph controls/cleanup, event CRUD, export path and
move acknowledgement/status, tags, bulk deletion and mobile/read-only flags.
Export launch uses the real API with the contract worker-skip header; terminal
status is a fixture, not a filesystem copy test. Native picker/OS integration
remains P6-3. Reports: `out/web-smoke/p5-8/browser`.


For `npm run test:organize`, initialize a new **p5-9** profile with empty media_dirs,
disabled processors/auto-scan and `--contract`. Seed its empty DB with
`.venv/Scripts/python.exe rust/crates/omoide-web/tests/browser/organize-fixture.py seed`.
The fixture needs ffmpeg/sqlite-vec and refuses nonempty media. Serve it on 8136
with `OMOIDE_GENERAL__WRITE_LOCATION_TO_FILES=false`, and a second server on 8137
using the same disposable profile with that override set to true. The latter
supplies real write-refusal metadata; only the first server accepts DB-only writes.
The runner verifies these settings before mutations. Thirteen Chrome groups cover
albums, selection, events, task refresh, places, tags, highlights, focused maps,
lookup, coordinate save/retry, blocked writes and mobile/feature flags. Public
tiles and Nominatim responses are fixtures; Rust API successes are unmocked.
Reports: `out/web-smoke/p5-9/browser`. `OMOIDE_WEB_BLOCKED_URL` overrides port 8137.


For `npm run test:review`, initialize a new **p5-10** disposable profile with
disabled auto-scan/processors and `--contract`. Configure exactly one writable
media directory: `out/web-smoke/p5-10/appdata/omoide/fixture-media` under this
checkout. Seed the empty DB with `.venv/Scripts/python.exe
rust/crates/omoide-web/tests/browser/review-fixture.py seed`, then serve on 8136.
The runner refuses other data/media directories before any mutations. Fourteen
Chrome groups cover review filters/totals/cursors, frozen selected/all-matching
actions, real record/file removal, cached-grid invalidation, processor launches,
duplicate master/resolution, missing status cleanup, broken thumbnail recovery
and no-progress/error handling, plus mobile/read-only boundaries. Reset restores
only fixed synthetic rows/originals/thumbnails. Partial duplicate feedback and
zero-progress retry are explicit response fixtures; task workers are skipped.
Reports: `out/web-smoke/p5-10/browser`.

P5-11 completes all 31 product pages, including configuration/profiles and
statistics. P5-12 bounds library card rendering above 200 loaded records while
retaining the full cache/selection/navigation list. Choose Show all loaded items
for native browser find or full-list accessibility. Geometry observers and
listeners are destroyed before their WASM callbacks are released.

To reproduce the release performance check, use an isolated server on port 8137
with data_dir `out/web-smoke/p5-12/appdata/omoide`, media_dirs empty, auto_scan
and automatic tagging off, and embedding processor disabled (no model prewarm).
After server initialization run `performance-fixture.py`, then `performance.mjs`
from tests/browser with PLAYWRIGHT_MODULE if using the supplied runtime. It
reads actual cursor pages, combines them into an explicit 10k response fixture,
and records mount/scroll/restore/resize/fallback results under that scratch root.

The P5-13 release smoke uses port 8138, fixed data/config roots under
`out/web-smoke/p5-13/appdata`, empty media_dirs, auto_scan/automatic tagging
off, prefer_gpu false, embedding processor active, and min_search_dist 0
(broad recall for synthetic test pictures). Initialize that isolated server,
then run `whole-app-fixture.py` and `whole-app.mjs` from tests/browser. Copy the
XLM-R Base ViT-B-32 model export into the isolated computed models_dir first;
never point the test at a personal profile/model cache. On the older Windows
MSVC dev box, set ORT_DYLIB_PATH as described in PLAN F47. The suite launches
one real selected-media embedding worker, checks three media/two scene vectors
and zero worker failures, then visits all 31 pages and tests actual CLIP text,
image and scene search. Only public map tiles are intercepted. It records
console/HTTP errors, mobile light screenshots and normalized vector evidence
under the fixed P5-13 scratch root. This is an integration check; the existing
Phase 2 parity suite owns numerical accuracy/retrieval compatibility.

The web path is complete. Actual Docker and Windows/macOS/Linux WebView/package
checks, native folder picking and signing remain Phase 6. Presentation mode is
a Docker-only runtime setting; non-Docker finalize intentionally resets it.

For the shared UI runner against a release bundle, set
`OMOIDE_WEB_TEST_RELEASE=1`; development-only demo navigation is intentionally
hidden in release, and the runner opens those test routes directly.

The frontend follow-up suite uses the disposable **p5-8** people profile and
its existing fixture. Run `npm run test:followup` with that isolated server on
8136. It verifies initial desktop history boundaries/back/forward, face selection
and scroll after source-media inspection, expandable person filters, suggested-face
meters, frozen close-match confirmation, library sort/filter bookmarks and mobile
layout. Reports and screenshots go to `out/web-smoke/frontend-followup`. The suite
checks `data_dir` and empty `media_dirs` before resetting its own fixture; it never
uses a personal profile. Chrome enables desktop header controls in its config
response; native WebView checks remain separate.

Individual processor runs now have persistent Pause/Resume controls in Activity,
including forced library-wide reruns. See [PROCESSOR_RUNS.md](../../../docs/rust-port/PROCESSOR_RUNS.md)
for lifecycle, API details and the self-contained `npm run test:resume` Chrome
check with a real blur worker and server restart.

Person timelines request 100 entries per page and pass the server's cursor
through unchanged. New cursors identify the last date/type/ID, so the next page
can continue within the same day. Yearly event occurrences participate in the
same ordering and page limit, within the earliest/latest dated media or one-time
event; February 29 is omitted in non-leap years. Date-only cursors remain valid
as bookmarks strictly before that day. `npm run test:timeline` starts its own
fresh synthetic profile/server and checks 130 same-day photos plus four events
through the actual API and day gallery. It requires the debug server and web
builds, installed Chrome, and Python (standard library only); output is retained
under `out/web-smoke/timeline-*` and the test stops its server on exit.

Relationship graphs start with direct connections and hide edge counts until
requested in Display options. Expand connection depth, filter by shared photos,
or highlight a person to follow their immediate connections. Highlighting centers
that person at a readable zoom; display toggles preserve dragged positions and
the viewport. Dense graphs reveal names on highlight, with all names available
under People in this view. `npm run test:relationships` checks an isolated dense
synthetic people profile on port 8147 (override `OMOIDE_WEB_TEST_URL`); screenshots
and its report go to `out/web-smoke/u9/browser`.
