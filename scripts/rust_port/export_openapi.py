"""Export the FastAPI OpenAPI schema as the reference contract for the Rust port.

Writes docs/rust-port/openapi.json (Rust port plan task P0-2). Runs against a
throwaway profile (see _isolate.py), so no real data is touched.

    uv run python scripts/rust_port/export_openapi.py [--out PATH]
"""

from __future__ import annotations

import argparse
import json
import shutil
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _isolate import REPO_ROOT, assert_isolated, isolate, prepare_reference_static  # noqa: E402

DEFAULT_OUT = REPO_ROOT / "docs" / "rust-port" / "openapi.json"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
    args = parser.parse_args()

    root = isolate()
    try:
        import app.api  # noqa: F401  (import order avoids the app.tasks cycle)
        prepare_reference_static(root)
        from app.main import app

        assert_isolated(root)
        schema = app.openapi()
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(
            json.dumps(schema, indent=2, ensure_ascii=False) + "\n",
            encoding="utf-8",
        )
        paths = schema.get("paths", {})
        operations = sum(len(v) for v in paths.values())
        print(f"Wrote {args.out} ({len(paths)} paths, {operations} operations)")
    finally:
        # Close log handlers so the temp profile can be removed on Windows.
        import logging

        logging.shutdown()
        shutil.rmtree(root, ignore_errors=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
