# Suggestions audit before 1.0

Audited 2026-12-12 against checkpoint `fa2db15`. This is a source/evidence audit, not a new full-platform test run. No optimization implementation, release, tag or push was performed in this audit.

The master plan's main task board is complete except P6-3, but its findings' **Later** cells are historical notes, not a maintained backlog. This audit covers all 168 non-empty Later cells, plus the adjacent residual issues called out below. Findings stay intact as historical evidence; use this document for their present disposition.

## Work worth doing before 1.0

| Work package | Findings | Current evidence and scope |
| --- | --- | --- |
| Fail safely on profile/schema/index problems | F5, F18, F24, F25, F167 | SAFE-1 fixed the startup fallback and added profile recovery. `omoide-db/src/migrations.rs::prepare_database` still warns; `startup.rs` continues; `vec_tables.rs` leaves dimensions unchanged; config reload has no model/index identity guard. Preserve databases, selected profiles and existing embeddings; no automatic re-embedding. Backend profile changes must also account for pending/pausing work. |
| Repair downloads and caches | F51, F52, F59 | `omoide-ml/src/download.rs` has no shared read timeout/retries; CLIP trusts `.complete`; faces trust the pack directory. Atomic extraction is already fixed. Verify required files, fail clearly and repair incomplete downloads. |
| Finish task/API correctness | F39/F162, F40/F145, F140, F150, F152, F154, F161 | Saved processor runs are safe, ordinary task launches are not fully serialized. Correct the embedding processor response, duplicate person-tag links, unknown API response, upload bounds and search pagination. Keep successful current UI flows working. F154 also retains a null name in create-person replies, missing parent validation on some mutations, and cleanup errors after committed face deletion; those are adjacent API-hardening items even though their Later cell is blank. |
| Make configuration consistent | F4, F7, F9, F10, F12, F167 | Case-insensitive suffix overrides, explicit boolean/path parsing, intentional new-profile preset defaults, env/file separation and consistent profile naming. UI grouping and Save/reload already work; do not implement them twice. |
| Make cleanup/reporting precise | F163, F165, F169 | Fix folder boundaries before bulk cleanup; report files actually kept/deleted; preserve unresolved duplicate members; allow explicit description clearing and consistent usable covers. Show total and browsable stats separately if changed. |
| Finish media/XMP correctness | F92, F100, F119 | Preserve an old thumbnail until replacement succeeds; avoid pointless unchanged XMP writes. Rating round trips are fixed; XMP wrapper/comments and location ownership semantics are distinct remaining interoperability work. |
| Finish clustering bookkeeping | F120, F124 | Invalid vectors must not stop later seed batches; rebuild centroids for people changed during leftover matching and retain accurate progress. These are separate from changing clustering algorithms. |
| Bring regression and release evidence current | F301, F303, R14/R19/R20 | Old detail browser checks still wait for a level-1 heading while the current viewer uses a toolbar title; some test scripts depend on contract server mode. Rerun/update affected suites before claiming 1.0 regression acceptance. Keep hardware/sample gaps explicit. |

## The five requested optimizations

All five are still unimplemented in the inspected paths. The SIMD and vectorized-resize improvements already shipped do not close DCT draft decoding or batched merging.

| ID | Optimization | Recommended implementation boundary |
| --- | --- | --- |
| L1 / F76 | Opt-in TensorRT FP16 | Keep FP32 default. Separate caches by precision; retain provider fallback; verify CLIP/ArcFace tolerances, detector output and labeled tagging quality before enabling the option. |
| L2 / F80 | Fix NVENC detection | Replace the 16x16 probe with a supported test frame; verify a real encode, retaining software fallback. |
| L3 / F90 | Draft JPEG decoding for thumbnails | Scale thumbnail decode where it helps; keep original files, stored previews and full-resolution perceptual-hash semantics intact. New previews may differ slightly. |
| L4 / F102 | Draft decoding of embedded RAW JPEG previews | Optimize eligible preview processing without changing full-resolution pHash or existing embeddings. Validate new model inputs against the stated numerical limits; decoded/non-JPEG RAW fallbacks still need full decode. |
| L5 / F135 | Faster similar-person merging | Profile the real database/merge loop, batch safe query/write work, and preserve deterministic greedy merge semantics. Do not replace it with transitive connected-component merging without a separate behavior evaluation. |

Also worth measuring: F119's unchanged XMP rewrite pass. It is a direct archive-scan cost, whereas DBCV and vector deduplication are algorithm changes rather than straightforward speedups.

Suggested order: schema/profile/index protection and deterministic regression harness; NVENC and cache/download repairs; thumbnail/RAW decode with parity checks; merge profiling/bookkeeping; optional FP16 with hardware quality gates. No old library needs forced processing to receive these changes.

## Already handled or no longer applicable

- F41/F136: UTC for new record writes and cleanup. Historical values are deliberately preserved by Q6; the old unknown timezone is not a decision to reopen.
- F42: live request handlers now provide Python-style coercion through Body/Checks.
- F45: live backend and frontend search payloads are typed; the old generated DTO is bypassed.
- F28/R18: actual scene/text/image search has model-backed coverage.
- F75/F77: TensorRT/provider packaging, cache reuse and CPU fallback are implemented.
- F82 and packaging follow-ups: reference HEIF packaging and hosted native/release builds are validated; remaining physical-device coverage is separate.
- F90: small-image/strip upscaling is fixed, but its draft-decode optimization is not.
- F100: favorite/star-rating XMP loss is fixed, but its other XMP questions are not.
- F156/F344: timeline same-day and recurring-event pagination is fixed.
- F298/F318/F319: preview diagnosis/retry and preservation of unrelated processor errors are fixed.
- F336-F338: saved single-processor continuation and launch/resume concurrency are fixed. This does not fix the generic launcher in F162.
- F27/F55/F79/F120's dead Python branch: do not maintain removed Python runtime code. The frozen reference remains historical.
- F321/F324/F326: the old failed throughput rounds are superseded by accepted F328/F329 results, not additional blockers.

## Deliberate deferrals and decisions

No new product decision is required to use conservative defaults for the five optimizations: FP16 remains opt-in, existing models/embeddings stay compatible, pHash remains exact, old media is not automatically reprocessed, and merge behavior is preserved.

Keep DBCV attempt scoring (F6), vector deduplication before clustering (F122), broad schema normalization (F2), unused nearest-resize fidelity (F53), CPU arena tuning (F58), the Dioxus parser adapter/toolchain upgrade (F171/F173), and JSON-null normalization (F117) outside the 1.0 optimization scope unless measurements or a concrete defect justify them. Existing REST, SQLx and historical timestamp choices are already decided/defaulted.

**One product decision remains before 1.0: the pretrained face-model policy (Q5).** The upstream [InsightFace license statement](https://github.com/deepinsight/insightface#license) distinguishes MIT code from pretrained models restricted to non-commercial research, and specifically directs buffalo_l licensing inquiries to its model owners. Omoide's noncommercial source license does not itself settle those model terms. Options are to establish permitted use while retaining compatible buffalo_l embeddings, adopt a replacement with an explicit migration, or require user-supplied face models. Model licensing does not block unrelated performance work.

Also update `THIRD_PARTY_NOTICES.md` for the actual Rust release: it still prominently describes removed Python/React/Qt components. This is documentation/redistribution inventory work, not a request to change the project's chosen PolyForm license.

R19 and P6-3/R20 hardware coverage, and R14 real RAW/phone-media samples, remain dependent on available hosts/files. No evidence from a Windows/browser run closes them.

## Every historical Later cell

Statuses are dispositions of findings, not a count of independent tasks: several findings describe the same issue, and a Partial entry may contain both fixed and unfinished behavior.

| Disposition | Findings |
| --- | ---: |
| Closed | 109 |
| Coverage | 3 |
| Deferred | 11 |
| Hardware | 5 |
| Obsolete | 4 |
| Open | 25 |
| Partial | 11 |

| Finding | Disposition | Current interpretation |
| --- | --- | --- |
| F2 | Deferred | Schema normalization remains optional; explicit writes/deletes already handle legacy drift. Avoid an unnecessary 1.0 database rebuild. |
| F4 | Partial | Runtime flag is still omitted, but the face workspace now has a Group by video control. Remaining work is configuration/default-flag cleanup, not missing grouping. |
| F5 | Fixed | SAFE-1 keeps the selected profile in the bootstrap. Startup reports the unavailable path and offers recovery. The explicit temporary profile uses a separate database and disables scans. |
| F6 | Deferred | HDBSCAN still scores attempts with the fallback, not DBCV. Keep current clustering selection for 1.0 unless separately evaluated. |
| F7 | Open | Environment paths are lowercased while suffix fields serialize as VIDEO_SUFFIXES/IMAGE_SUFFIXES. Documented overrides remain ineffective. |
| F9 | Open | Unset presets are inferred from legacy field defaults; fresh defaults can resolve to Custom. Make fresh-profile labeling/defaults intentional without rewriting existing thresholds. |
| F10 | Open | de_media_dirs still uses truthy() for read_only and normalizes empty strings. Parse booleans and reject empty folder paths explicitly. |
| F12 | Open | load_settings seeds from overridden settings; save persists the effective configuration. Keep env overrides separate from stored file settings. |
| F18 | Open | ensure_vec_tables uses CREATE IF NOT EXISTS and leaves existing dimensions untouched. Config reload resets the encoder without a model/index compatibility guard. Same-dimension model changes also need protection. |
| F24 | Open | prepare_database and startup still warn and continue after migration errors. Stop before normal processing on an unknown/failed schema. |
| F25 | Open | add_tagging_feedback still unconditionally adds auto_source and creates its objects. Make the revision safe for partially upgraded/drifted databases. |
| F27 | Obsolete | Old Alembic filename cleanup belongs to the removed Python application; Rust dispatches by revision ID. |
| F28 | Closed | P5-13 provides actual scene-vector/search coverage; the README demo also scans real videos. No personal dev-profile import is required. |
| F39 | Open | cancel_task still returns {}. Cancellation itself works; return the updated task as an API cleanup (same issue as F162). |
| F40 | Open | get_processor(embedding_extractor) still queries the first tag. Correct that response without removing processor endpoints used elsewhere. |
| F41 | Closed | Superseded by F136 and Q6: new writes and cleanup use utc_now; legacy values deliberately remain unchanged. |
| F42 | Closed | Live routes use Body/Checks with Python-style coercion. The early strict generated-request DTO difference no longer describes the server request path. |
| F45 | Closed | The server CombinedMediaSearchResult and web CombinedPage are now typed. The historical generated OpenAPI DTO remains untyped but is bypassed in these live paths. |
| F47 | Deferred | Local build-tool upgrade is optional; hosted MSVC packages and the explicit dynamic-runtime build path already exist. Not a product runtime defect. |
| F51 | Partial | A socket-timeout client exists for selected uses, but the shared CLIP/model downloader still has only a connect timeout and no retry loop. |
| F52 | Open | CLIP ensure_model_files returns immediately for .complete, without checking required files or repairing missing/corrupt content. |
| F53 | Deferred | Nearest-neighbor pixel-boundary parity is unused by the supported model preprocess configurations. No 1.0 change needed. |
| F55 | Obsolete | Pinning the Python InsightFace dependency is irrelevant to the Rust runtime; keep the frozen reference pinned. |
| F58 | Deferred | The dead environment flag was not ported. Disabling the CPU arena is an optional measured memory tradeoff, not an unfixed bug. |
| F59 | Partial | Atomic .part download/extraction is implemented; an existing buffalo_l directory is still trusted without required-file validation. |
| F73 | Obsolete | The old Python lab report is historical; the numerical gate re-evaluates stored scores. Do not mutate private lab data merely to refresh an old report. |
| F74 | Partial | Current session tests compare GPU/CPU RAM scores, with provider differences allowed. That is not the full labeled tagging-quality gate required before adding FP16. |
| F75 | Closed | TensorRT installation/provider priority and persisted engines were implemented and validated in P2-0/P6-2. |
| F76 | Open | L1: TensorRT sessions are still FP32; no opt-in FP16 setting or precision-separated cache prefix is wired through. |
| F77 | Closed | P6-2 packages real provider files in the image; the original dangling-build-cache-symlink problem is superseded. |
| F78 | Open | Windows ffmpeg which() still prepends current_dir unless NoDefaultCurrentDirectoryInExePath is set. Remove implicit cwd priority. |
| F79 | Obsolete | The global Python subprocess monkeypatch is not in the Rust runtime; Rust applies process flags per command. |
| F80 | Open | L2: probe_encoder still uses color=c=black:s=16x16:d=0.1, so NVENC can be incorrectly rejected. |
| F82 | Closed | CPU and GPU Docker share the pinned libheif decoder build; broader real-media coverage remains separate. |
| F83 | Hardware | The separate MSVC CRT build setting is not explicitly wired in Cargo. Verify the current native link output before changing it; track with P6-3 packaging, not as a proven user-facing failure. |
| F86 | Coverage | Synthetic video parity exists; real phone VFR/rotation/start-time fixtures remain useful before expanding format guarantees. |
| F90 | Partial | Small-image/strip upscaling is fixed. L3 remains open: photo thumbnails still use full decode rather than DCT draft scaling. |
| F92 | Open | Video thumbnail regeneration still treats an existing target after ffmpeg success as new output. Generate to a temporary target and replace only after successful output. |
| F100 | Partial | Favorite/rating export is fixed. XMP comments/wrappers, city vs sublocation semantics and sidecar-removal ownership behavior remain separate interoperability work. |
| F102 | Open | L4: RAW JPEG previews are still marked loaded, preventing draft decoding for the processing frame. Preserve the full-resolution pHash path. |
| F117 | Deferred | Historical JSON null vs SQL NULL representation is retained. Normalize only with explicit compatibility checks if it produces a concrete problem. |
| F119 | Open | Known-media scans still rewrite every XMP sidecar when writing is enabled. Export only changed state, preserving ownership/feedback semantics. |
| F120 | Partial | The dead Python chunk branch was not ported. The live Rust batch loop still advances/stops using filtered usable vectors, so invalid vectors can truncate seed processing. |
| F122 | Deferred | Deduplicating identical vectors before clustering is not implemented; it changes neighbor weighting and cluster membership. Evaluate separately from speed-preserving merge optimization. |
| F124 | Open | The merge pass still clears progress, and the leftover matching pass does not rebuild all changed person centroids. Refresh affected centroids before finishing. |
| F140 | Open | Unknown API GET/HEAD requests still reach the SPA HTML fallback. Return a JSON 404 while retaining frontend route fallback. |
| F145 | Partial | The live detail route supplies people and orphan faces, but its legacy faces field and nested persons field remain empty. list_media tags still use the join and repeated values, so duplicate rows/comma parsing need cleanup. F40 is still open. |
| F148 | Deferred | Windows file reveal works per user testing. Replace Explorer /select only if a reproducible issue appears; no required rewrite. |
| F150 | Open | DefaultBodyLimit remains disabled globally. Add an explicit image-upload bound with a clear UI error; do not reintroduce the old 2 MB regression. |
| F152 | Open | Tag and exact-filename search still have unbounded paths and unchecked limits. Add bounded, stable pagination and consistent validation. |
| F156 | Closed | Q7/F344 fixes same-day and recurring-event paging; exact API and browser regressions are present. |
| F161 | Open | add_tag_to_person still issues a bare INSERT. A repeated person-tag association can still return a database 500; make it idempotent. |
| F162 | Partial | U12 serializes saved single-processor create/resume, but generic create_and_run_task still checks only running tasks. Cancel still returns {}. Do not mark all task races fixed. |
| F163 | Open | Album PATCH still flattens optional description, preventing explicit null clearing. Album/event/place cover rules still differ. |
| F165 | Open | Missing-file path_prefix still uses prefix%, so folder a can match ab. Read-only skips need accurate action summaries and duplicate-group retention; never count kept files as deleted. |
| F167 | Partial | UI Save already calls reload and profile aliases are fixed (F313). API save/reload separation and naming inconsistencies remain; backend profile mutation guard still checks running only, unlike the stronger UI gating. |
| F169 | Deferred | Stats still count all records, including missing/broken. Prefer explicit total vs browsable counts rather than silently redefining the existing total. |
| F171 | Deferred | Keep the verified query parser adapter until an upstream fix is actually checked; no Dioxus upgrade is required for optimization work. |
| F173 | Deferred | Pinned Dioxus versions and explicit --package remain intentional. Dependency upgrades require their own validation, not automatic cleanup. |
| F175 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F176 | Closed | Browser renderer lifecycle/retry/resize checks are recorded under P5-3; remaining native-platform checks belong to P6-3. |
| F177 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F179 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F180 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F181 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F182 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F183 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F184 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F185 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F186 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F187 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F188 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F189 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F190 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F191 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F192 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F193 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F194 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F195 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F196 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F197 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F198 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F199 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F200 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F201 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F202 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F203 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F204 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F205 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F206 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F207 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F208 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F209 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F210 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F211 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F212 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F213 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F214 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F215 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F216 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F217 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F264 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F265 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F266 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F267 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F268 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F269 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F270 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F271 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F272 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F273 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F274 | Coverage | Pinned decoder validation passed on synthetic fixtures; add broader real HEIC/phone samples when available (R14). |
| F275 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F276 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F277 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F278 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F279 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F280 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F281 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F282 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F283 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F284 | Hardware | Bundled-resource resolution and hosted packages are implemented. Further real-device acceptance remains under R20. |
| F285 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F286 | Hardware | This is the still-open P6-3 native platform matrix, not another unimplemented feature. |
| F287 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F288 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F289 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F290 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F291 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F292 | Hardware | Extracted AppImage resource lookup is fixed; broader native AppImage/Wayland runtime acceptance remains R20. |
| F293 | Hardware | Installed-package rendered-UI/startup smoke is implemented and hosted checks passed; actual hardware inference/Wayland coverage remains R20. |
| F294 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F295 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F298 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F301 | Open | Cutover is released, but the full U1-U10 interaction changes need a concise 1.0 release-note entry; current Unreleased mostly lists branding/graph/resume/timeline. |
| F303 | Partial | Contract-task headers and relative-date library seeding are already present. Enforce the correct server mode and rerun the current UI suites; old viewer selectors still expect removed headings. |
| F306 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F308 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F312 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F317 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F318 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F319 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F320 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F321 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F322 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F323 | Coverage | One vanished reference original was explicitly omitted only in a copied fixture. Restore/replace that coverage if the original becomes available; do not alter historical fixture evidence. |
| F324 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F325 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F326 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F327 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F328 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F329 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F330 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F331 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F332 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F333 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F334 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F335 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F336 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F337 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F338 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F339 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F340 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F341 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F342 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F343 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F344 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
| F345 | Closed | Implemented/validated or superseded by its completed phase; this Later cell is a historical verification/phase note, not a remaining feature task. |
