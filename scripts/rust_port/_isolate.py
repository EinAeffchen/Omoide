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


def python_source_root() -> Path:
    """The legacy source, kept outside the Rust product tree after cutover."""
    if (REPO_ROOT / "app/__init__.py").is_file():
        return REPO_ROOT
    from python_reference import ensure_reference
    return ensure_reference()


def prepare_reference_static(root: Path) -> None:
    """Provide API harness assets before the frozen app mounts StaticFiles."""
    from app.config import settings

    built = python_source_root() / "frontend/dist"
    if (built / "index.html").is_file():
        settings.general.static_dir = built
    elif not settings.general.static_dir.is_dir():
        static = root / "reference-static"
        static.mkdir(exist_ok=True)
        (static / "index.html").write_text(
            "<!doctype html><html><head><title>Omoide API reference</title></head><body></body></html>",
            encoding="utf-8",
        )
        settings.general.static_dir = static

# The real OS config dir, captured before isolate() rewrites the env vars.
_ORIGINAL_CONFIG_BASE = (
    os.getenv("APPDATA") if sys.platform == "win32" else os.getenv("XDG_CONFIG_HOME")
)


def real_config_dir() -> Path:
    """The user's real ``<config>/omoide`` dir = the *default* profile.

    It's the development profile (see memory smol-test-data-policy). Never use
    the bootstrap's active profile, which may be the user's real library.
    """
    if _ORIGINAL_CONFIG_BASE:
        base = Path(_ORIGINAL_CONFIG_BASE)
    elif sys.platform == "win32":
        base = Path.home() / "AppData" / "Roaming"
    elif sys.platform == "darwin":
        base = Path.home() / "Library" / "Application Support"
    else:
        base = Path.home() / ".config"
    return base / "omoide"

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
    reference = str(python_source_root())
    if reference not in sys.path:
        sys.path.insert(0, reference)
    return root


def _link_dir(link: Path, target: Path) -> None:
    """Directory link that needs no admin rights (junction on Windows)."""
    link.parent.mkdir(parents=True, exist_ok=True)
    if sys.platform == "win32":
        import _winapi

        _winapi.CreateJunction(str(target), str(link))
    else:
        link.symlink_to(target, target_is_directory=True)


def unlink_dirs(root: Path) -> None:
    """Remove the directory links below ``root`` (never their targets)."""
    for link in (root / "omoide" / "models", root / "profile" / ".omoide" / "thumbnails"):
        if os.path.islink(link) or (hasattr(os.path, "isjunction") and os.path.isjunction(link)):
            os.rmdir(link) if sys.platform == "win32" else link.unlink()


def isolate_with_profile_copy(
    source: Path | None = None,
    *,
    link_models: bool = True,
    link_thumbnails: bool = True,
) -> tuple[Path, Path]:
    """Isolate, then activate a COPY of the default profile (config + DB).

    Layout under the temp ``root``:
      omoide/bootstrap.yaml   active_profile -> root/profile
      omoide/models           junction -> real models dir (downloads land there)
      profile/config.yaml     copy, with all media dirs forced read_only, no file
                              writes (location/XMP), no auto-scan, no update check
      profile/database/       copy of omoide.db (+ -wal/-shm)
      profile/.omoide/thumbnails  junction -> real thumbnails (read for serving)
    Returns ``(root, profile_dir)``. Call ``unlink_dirs(root)`` before deleting root.
    """
    import shutil

    import yaml

    source = Path(source) if source else real_config_dir()
    if not (source / "config.yaml").is_file():
        raise FileNotFoundError(f"no config.yaml in source profile {source}")
    root = isolate()
    profile = root / "profile"
    (profile / "database").mkdir(parents=True)

    config = yaml.safe_load((source / "config.yaml").read_text(encoding="utf-8")) or {}
    general = config.setdefault("general", {})
    for media_dir in general.get("media_dirs") or []:
        if isinstance(media_dir, dict):
            media_dir["read_only"] = True
    general["write_location_to_files"] = False
    general["write_xmp_sidecars"] = False
    general["update_check_repo"] = None
    config.setdefault("scan", {})["auto_scan"] = False
    (profile / "config.yaml").write_text(
        yaml.safe_dump(config, sort_keys=False, allow_unicode=True), encoding="utf-8"
    )

    db = source / "database" / "omoide.db"
    for suffix in ("", "-wal", "-shm"):
        src = db.with_name(db.name + suffix)
        if src.exists():
            shutil.copy2(src, profile / "database" / src.name)

    config_dir = root / "omoide"
    config_dir.mkdir()
    (config_dir / "bootstrap.yaml").write_text(
        yaml.safe_dump(
            {"active_profile": str(profile), "profiles": [{"name": "PortFixture", "path": str(profile)}]}
        ),
        encoding="utf-8",
    )
    if link_models and (source / "models").is_dir():
        _link_dir(config_dir / "models", source / "models")
    thumbs = source / ".omoide" / "thumbnails"
    if link_thumbnails and thumbs.is_dir():
        _link_dir(profile / ".omoide" / "thumbnails", thumbs)
    return root, profile


def assert_isolated(root: Path) -> None:
    """Fail loudly if the loaded settings point outside ``root``.

    Uses absolute (not resolved) paths: models/thumbnails may be junctions to
    the real default profile on purpose.
    """
    from app.config import settings

    root = Path(root).resolve()
    for label, path in (
        ("data_dir", settings.general.data_dir),
        ("database_dir", settings.general.database_dir),
        ("models_dir", settings.general.models_dir),
    ):
        absolute = Path(os.path.abspath(path))
        if root != absolute and root not in absolute.parents:
            raise RuntimeError(f"{label} escaped isolation: {absolute} (root {root})")


def stable_hdbscan_mst_sort() -> None:
    """Sort hdbscan's minimum spanning tree edges with a stable sort (F362).

    ``hdbscan_`` orders the MST with ``np.argsort``, whose default sort is
    numpy's SIMD quicksort: equal edge weights (common, because mutual
    reachability distances repeat core distances) come out in an order that
    depends on the CPU (AVX2, AVX-512, ARM), and the condensed tree follows
    it. The Rust port sorts stably, so the references patch the same rule in.
    Only ``hdbscan.hdbscan_`` sees the change; every other ``np.argsort``
    keeps numpy's default.
    """
    import types

    import numpy
    import hdbscan.hdbscan_ as hdbscan_module

    def argsort(values, *args, **kwargs):
        kwargs["kind"] = "stable"
        return numpy.argsort(values, *args, **kwargs)

    proxy = types.ModuleType("numpy_stable_argsort")
    proxy.__getattr__ = lambda name: getattr(numpy, name)
    proxy.argsort = argsort
    hdbscan_module.np = proxy
