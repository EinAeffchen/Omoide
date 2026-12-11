"""Materialize the frozen Python/React reference from Git for parity/rollback.

Only source files from the local v0.7.9 tag are extracted under ignored out/.
No application imports, profile access, network fetch or Git writes.
"""
import io
import json
from pathlib import Path
import subprocess
import shutil
import tarfile
import tempfile

REPO = Path(__file__).resolve().parents[2]
REF = "v0.7.9"
COMMIT = "9a95f2370ff173352164d18b2825d3896c555849"
CACHE = REPO / "out/python-reference-v0.7.9"
PATHS = ("app", "alembic", "alembic.ini", "frontend", "pyproject.toml", "uv.lock", "README.md", "LICENSE.md")


def ensure_reference():
    marker = CACHE / "reference.json"
    if marker.is_file() and json.loads(marker.read_text(encoding="utf-8")).get("commit") == COMMIT:
        if (CACHE / "app/__init__.py").is_file() and (CACHE / "alembic.ini").is_file():
            return CACHE
    if CACHE.exists():
        raise RuntimeError(f"Incomplete/modified reference cache at {CACHE}; use a fresh cache directory")
    try:
        actual = subprocess.check_output(["git", "rev-parse", f"{REF}^{{commit}}"], cwd=REPO, text=True).strip()
    except subprocess.CalledProcessError as error:
        raise RuntimeError(f"Reference tag unavailable. Fetch it explicitly with: git fetch origin tag {REF}") from error
    if actual != COMMIT:
        raise ValueError("Python reference tag does not match the pinned commit")
    data = subprocess.check_output(["git", "archive", "--format=tar", COMMIT, "--", *PATHS], cwd=REPO)
    CACHE.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="python-reference-stage-", dir=CACHE.parent) as directory:
        stage = Path(directory)
        with tarfile.open(fileobj=io.BytesIO(data)) as archive:
            if any(not (item.isfile() or item.isdir()) for item in archive.getmembers()):
                raise ValueError("Reference archive contains unexpected links or special files")
            archive.extractall(stage, filter="data")
        if not (stage / "app/__init__.py").is_file():
            raise ValueError("Reference archive is missing the Python package")
        # TemporaryDirectory has an owner-only Windows ACL. Copy into a new
        # workspace directory so the developer can also read the reference.
        # Write the completion marker last; partial copies are never reused.
        shutil.copytree(stage, CACHE)
        (CACHE / "reference.json").write_text(json.dumps({"ref": REF, "commit": COMMIT})+"\n", encoding="utf-8")
    return CACHE


if __name__ == "__main__":
    print(ensure_reference())
