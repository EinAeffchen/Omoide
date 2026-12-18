# Contributing to Omoide with an AI agent

These instructions apply across the repository. Omoide manages personal photos,
videos and face data. Protect the originals and the work people put into their
libraries.

## Before editing

- Read the relevant part of [README.md](README.md) and the [Rust workspace guide](rust/README.md).
  Check `git status --short` and the existing diff. Preserve unrelated work.
- Trace one similar feature through its callers and tests. Keep the patch focused.
  For a bug, add a regression test that reproduces the failure.
- Use disposable media copies and an isolated profile. The default `make rust-run`
  opens the default profile. Set `CONFIG_DIR` to a test directory or follow the
  standalone test setup in the workspace guide. Check media and data paths before
  running scans, migrations, merges or deletion tests.
- Keep real photos, face crops, EXIF locations, databases, local settings and
  secrets out of commits, PR screenshots, logs and external services.

## Where to make changes

The application lives in `rust/crates/`. Follow the conventions of the crate you edit.

- **API and storage** — Start with `omoide-server/src/routes/`, shared request and
  response types in `omoide-types`, and SQLx queries and migrations in `omoide-db`.
  Preserve existing clients and saved libraries. Check the generator before editing
  generated types. Test schema changes on both a fresh database and an upgrade.
- **Permissions and paths** — Enforce presentation mode on the server as well as
  in the UI. Keep local-only actions local and validate file paths against the
  configured media roots. Test a denied request alongside the successful one.
- **Search and lists** — Bind user input in SQL. Filter before pagination, use a
  stable tie-breaker and check the next page for missing or repeated results.
  Include manual links as well as face detections when matching people.
- **Web** — Use the [Dioxus guide](rust/crates/omoide-web/README.md), existing
  controls in `omoide-web/src/ui/` and clients in `omoide-web/src/api/`. Check keyboard access,
  a narrow viewport and read-only mode. Use English source keys with `i18n::t`
  or `i18n::tr`. Update `de.json`, `es.json` and `ja.json` in `omoide-web/locales/`
  together, preserving placeholders and leaving user content unchanged.
- **Processing** — Keep decoding and metadata in `omoide-media`, inference in
  `omoide-ml` and scheduling in `omoide-tasks`. Preserve manual corrections on
  reprocessing. Check the CPU path and document any model or GPU prerequisites.

## Verification and pull requests

Run Cargo commands from `rust/` to use the pinned toolchain. See
[CI](.github/workflows/rust.yml) for platform prerequisites. On Windows use
`cargo xtask tools` to locate NASM and add its directory to `PATH` for native builds.

| Change | Checks |
| --- | --- |
| Rust | `cargo fmt --all -- --check` |
| Backend | `cargo clippy --all-targets -- -D warnings` and `cargo test` |
| Web | `cargo xtask check` runs WASM Clippy and web unit tests separately from the backend |
| UI strings | Run `python scripts/check_translations.py` from the repository root |
| Dependencies | Review the lockfile and run `cargo xtask licenses --check` |

For a focused backend test, use the crate and test file name, for example
`cargo test -p omoide-server --test search`. The default `cargo test` excludes
the web and desktop crates. Parity tests can skip when local fixtures are absent.

For UI interactions, build with `cargo xtask web`. From
`rust/crates/omoide-web/tests/browser/`, run `npm ci` and the relevant scripts
such as `npm run test:inputs` or `npm run test:i18n`. Check each script's setup
first. Some require a dedicated fixture server and reset its data.

Record user-facing changes in the Added, Changed or Fixed section of
`[Unreleased]` in [CHANGELOG.md](CHANGELOG.md). Update usage docs when workflows change. Leave
version bumps, tags and publishing to the release process.

Review the final diff. In the PR, explain the behavior, how to reproduce or
verify it, the checks you ran and any skipped coverage. Call out migration or
data-loss risks. Use synthetic examples for UI screenshots.
