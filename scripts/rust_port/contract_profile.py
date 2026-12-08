"""Profile copies for the contract tool (rust/tools/contract, PLAN P4-2).

    python -I scripts/rust_port/contract_profile.py create
        -> prints {"root": ..., "profile": ..., "database": ...} as JSON
    python -I scripts/rust_port/contract_profile.py cleanup <root>

`create` makes the same copy record_api.py records on
(_isolate.isolate_with_profile_copy: config + DB copied, media dirs read-only,
no file writes, models/thumbnails linked). `cleanup` removes the links first,
then the copy, so the linked real models and thumbnails are never touched.
Never imports `app`.
"""

from __future__ import annotations

import json
import shutil
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _isolate import isolate_with_profile_copy, unlink_dirs  # noqa: E402


def main(argv: list[str]) -> int:
    if argv[:1] == ["create"]:
        root, profile = isolate_with_profile_copy()
        print(json.dumps({"root": str(root), "profile": str(profile),
                          "database": str(profile / "database" / "omoide.db")}))
        return 0
    if len(argv) == 2 and argv[0] == "cleanup":
        root = Path(argv[1]).resolve()
        if not root.name.startswith("omoide-port-"):
            print(f"refusing to delete {root}: not a profile copy", file=sys.stderr)
            return 2
        unlink_dirs(root)
        for link in (root / "omoide" / "models", root / "profile" / ".omoide" / "thumbnails"):
            if link.exists() and (link.is_symlink() or getattr(link, "is_junction", lambda: False)()):
                print(f"refusing to delete {root}: {link} is still a link", file=sys.stderr)
                return 2
        shutil.rmtree(root, ignore_errors=True)
        return 0
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
