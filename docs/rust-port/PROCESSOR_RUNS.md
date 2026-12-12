# Pause and resume individual processor runs

Open **Activity → Individual Processors**, enable **Force reprocess all files**
if needed, and start a processor. **Pause** finishes the current file and saves
the remaining work. Once the row says **paused**, **Resume** continues that same
run. Reloading the page or restarting Omoide keeps the saved progress.

**Cancel** discards the remaining queue. Completed results are kept. To start a
new run of the same processor, first resume or cancel its paused run. Other
processors can run while it is paused. Resume uses the current processor
settings; keep those settings unchanged for consistent results across a run.

Only library-wide individual processor runs support these controls. A scan,
clustering job or selected-media rerun continues to use its existing lifecycle.
Runs started by older versions cannot be resumed because they have no saved
queue. Unexpected interruption can repeat the file that was in progress; files
with saved completion checkpoints are skipped. Load errors/panics retain a
paused continuation and expose failure details rather than losing the queue.

## Persistence and API

`processor_run` stores task ID, processor name, force mode and initialization
state. `processor_run_item` stores the remaining media IDs. The first execution
snapshots eligible media once; later imports are excluded, and deleted/missing
files leave the queue without shifting another file out of the run. Media flags,
queue removal and the processed count commit together at each file boundary.
Processor-owned writes before that checkpoint can be repeated after a crash.

These are additive Rust tables; the historical Alembic head and existing media
schema are unchanged. Startup/shutdown task cleanup pauses saved runs instead
of cancelling or deleting them. They never resume automatically on startup.

| Route | Behavior |
|---|---|
| `POST /api/tasks/run_processor/{name}?force=true` | Create a saved run; matching pending/running requests reuse it; conflicting runs return 409 |
| `POST /api/tasks/{id}/pause` | Pending → paused; running → pausing → paused after current file/resource release |
| `POST /api/tasks/{id}/resume` | Paused → pending; dispatch the original queue once |
| `POST /api/tasks/{id}/cancel` | Cancel pending/running/pausing/paused work and discard its remaining queue |
| `GET /api/tasks/active` | Includes paused and pausing runs, with optional `processor_name` and `force` metadata |
| `GET /api/tasks/{id}` | Same persisted counts/status/metadata plus existing transient progress fields |

Pause/resume accept only saved runs and respect presentation mode. A SQLite
write transaction serializes create/resume; workers atomically claim pending
tasks. Pausing still blocks another processor launch until the worker stops.
The frozen Python OpenAPI stays unchanged; `gen_types.py` adds Rust's two task
statuses and optional metadata while preserving old recorded DTO round trips.

## Verification

The task pipeline tests cover pause after 101/205 files, recovery with a fresh
registry, deleted/missing/new media, cancellation, writer-lock waits and errors.
API tests cover concurrent create/resume, conflicting force modes and processors,
unsupported tasks, missing IDs and presentation mode.

For the real-worker Chrome check, build the debug web app and `omoide-server`,
then run `npm run test:resume` from `rust/crates/omoide-web/tests/browser`.
It creates `out/web-smoke/resume` (refusing to overwrite an existing directory),
owns its synthetic profile and test server on port 8149, runs actual blur on
130 generated photos, pauses through Activity, restarts the server and resumes.
It checks that completed scores stay untouched. `OMOIDE_TEST_SERVER`,
`OMOIDE_TEST_PYTHON` and `OMOIDE_RESUME_TEST_PORT` override its executable,
development Python and port. Evidence stays under that fixed scratch root.
