"""Isolate the Omoide Python app from real user data before importing ``app``.

Importing ``app.config`` resolves the active profile from bootstrap.yaml in the
OS config dir and may write to it (profile fallback), open the real database
and write logs. Every rust_port script must call ``isolate()`` BEFORE any
``import app...`` so the import only ever sees a throwaway profile.

Usage::

    from _isolate import isolate, assert_isolated
    root = isolate()              # or isolate(Path("some/scratch/dir"))
    import app.main               # safe now
    assert_isolated(root)         # double-check resolved paths
"""

from __future__ import annotations

import os
import sys
import tempfile
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]

# Variables that would redirect the app to real data or change its mode.
_STRIP_EXACT = {"IS_DOCKER", "DATA_DIR", "SQLITE_VEC_PATH", "CUSTOM_TAGS", "DOMAIN"}
_STRIP_PREFIX = ("OMOIDE_",)


def isolate(root: Path | None = None) -> Path:
    """Point the OS config dir at ``root`` (a new temp dir by default)."""
    if "app" in sys.modules or any(m.startswith("app.") for m in sys.modules):
        raise RuntimeError("isolate() must run before anything imports `app`")
    root = Path(root) if root else Path(tempfile.mkdtemp(prefix="omoide-port-"))
    root = root.resolve()
    root.mkdir(parents=True, exist_ok=True)
    for key in list(os.environ):
        if key in _STRIP_EXACT or key.startswith(_STRIP_PREFIX):
            del os.environ[key]
    # Windows reads APPDATA, Linux/macOS read XDG_CONFIG_HOME (see
    # app/config/profiles.py::get_os_app_config_dir).
    os.environ["APPDATA"] = str(root)
    os.environ["XDG_CONFIG_HOME"] = str(root)
    if str(REPO_ROOT) not in sys.path:
        sys.path.insert(0, str(REPO_ROOT))
    return root


def assert_isolated(root: Path) -> None:
    """Fail loudly if the loaded settings point outside ``root``."""
    from app.config import settings

    root = Path(root).resolve()
    for label, path in (
        ("data_dir", settings.general.data_dir),
        ("database_dir", settings.general.database_dir),
        ("models_dir", settings.general.models_dir),
    ):
        resolved = Path(path).resolve()
        if root != resolved and root not in resolved.parents:
            raise RuntimeError(f"{label} escaped isolation: {resolved} (root {root})")
