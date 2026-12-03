"""Download and cache the default RAM++ export; explicit model paths stay local."""
from __future__ import annotations

from dataclasses import dataclass
import hashlib
import json
from pathlib import Path
import threading
from urllib.request import urlopen

from app.logger import logger

MODEL_REPO = "AX1Y2JP/recognize-anything-plus-model-ONNX"
MODEL_REVISION = "aa4ee9c6e449e9dd8b20580a938d24b38dd5fcfb"
MODEL_FILE = "onnx/vision_model_fp16.onnx"
DOWNLOAD_TIMEOUT_SECONDS = 60


@dataclass(frozen=True)
class ModelFile:
    name: str
    size: int
    sha256: str


REQUIRED_FILES = (
    ModelFile(MODEL_FILE, 428548973, "4ab120c33d5174b794cebb9209367a301bc59e8637cb95c7c9519705acf8739c"),
    ModelFile("tag_embeddings.npy", 478894208, "1beec774ad0a04341e0839bd532a7be995285e5809ed8ed6cd553d7727a68d2e"),
    ModelFile("ram_tag_list.txt", 41904, "5d96d2f7225527480ad773aaac76b6e5c08a18adf6eae9ca7d2ab923d5e7bd8b"),
    ModelFile("ram_tag_list_threshold.txt", 22016, "b6f81d0de1bc7f9c251af512c413eae976c77dbfbadf700d4e3d90510f4c6447"),
    ModelFile("LICENSE", 11306, "d38f4edcfb09332fa497fd3ce52bd6c13dd73fa5acb8418a47aece5a2d311f26"),
)

_download_lock = threading.Lock()
_state_lock = threading.Lock()
_states: dict[str, dict] = {}
_workers: dict[str, threading.Thread] = {}


def ram_model_directory(model_path: Path) -> Path:
    return model_path.parent.parent if model_path.parent.name.lower() == "onnx" else model_path.parent


def default_model_directory(models_dir: Path) -> Path:
    return models_dir / "ram" / "recognize-anything-plus-model-ONNX"


def _key(directory: Path) -> str:
    return str(directory.resolve())


def _update(directory: Path, **changes) -> None:
    with _state_lock:
        _states.setdefault(_key(directory), {}).update(changes)


def _read_marker(directory: Path) -> dict:
    try:
        marker = json.loads((directory / ".complete").read_text(encoding="utf-8"))
        if isinstance(marker, dict) and marker.get("revision") == MODEL_REVISION:
            files = marker.get("files")
            return files if isinstance(files, dict) else {}
    except (OSError, ValueError):
        pass
    return {}


def _unchanged(path: Path, file: ModelFile, marker: dict) -> bool:
    try:
        stamp = path.stat()
        return stamp.st_size == file.size and marker.get(file.name) == [stamp.st_size, stamp.st_mtime_ns]
    except OSError:
        return False


def _valid_file(path: Path, file: ModelFile, marker: dict) -> bool:
    if _unchanged(path, file, marker):
        return True
    try:
        if path.stat().st_size != file.size:
            return False
        with path.open("rb") as source:
            return hashlib.file_digest(source, "sha256").hexdigest() == file.sha256
    except OSError:
        return False


def _download_file(directory: Path, file: ModelFile, completed: int) -> None:
    destination = directory / file.name
    destination.parent.mkdir(parents=True, exist_ok=True)
    temporary = destination.with_name(destination.name + ".part")
    url = f"https://huggingface.co/{MODEL_REPO}/resolve/{MODEL_REVISION}/{file.name}"
    logger.info("Downloading RAM++ file %s (%d bytes)", file.name, file.size)
    digest = hashlib.sha256()
    downloaded = 0
    try:
        with urlopen(url, timeout=DOWNLOAD_TIMEOUT_SECONDS) as response, temporary.open("wb") as output:
            while chunk := response.read(1024 * 1024):
                downloaded += len(chunk)
                if downloaded > file.size:
                    raise ValueError(f"RAM++ download size mismatch: {file.name}")
                output.write(chunk)
                digest.update(chunk)
                _update(directory, downloaded_bytes=completed + downloaded)
        if downloaded != file.size or digest.hexdigest() != file.sha256:
            raise ValueError(f"RAM++ download verification failed: {file.name}")
        temporary.replace(destination)
    except Exception:
        temporary.unlink(missing_ok=True)
        raise


def ensure_ram_model_files(models_dir: Path) -> Path:
    """Fetch missing/corrupt files once, with atomic writes and pinned checksums.

    Completed caches work offline. The marker avoids hashing almost a GB on
    every load; changed files are revalidated before they can be used.
    """
    directory = default_model_directory(Path(models_dir))
    total = sum(file.size for file in REQUIRED_FILES)
    with _download_lock:
        _update(directory, status="downloading", downloaded_bytes=0,
                total_bytes=total, current_file=None, error=None)
        try:
            marker = _read_marker(directory)
            completed = 0
            for file in REQUIRED_FILES:
                _update(directory, current_file=file.name)
                if not _valid_file(directory / file.name, file, marker):
                    _download_file(directory, file, completed)
                completed += file.size
                _update(directory, downloaded_bytes=completed)
            verified = {}
            for file in REQUIRED_FILES:
                stamp = (directory / file.name).stat()
                verified[file.name] = [stamp.st_size, stamp.st_mtime_ns]
            temporary = directory / ".complete.part"
            temporary.write_text(json.dumps({"revision": MODEL_REVISION, "files": verified}), encoding="utf-8")
            temporary.replace(directory / ".complete")
        except Exception as error:
            _update(directory, status="error", error=str(error))
            raise
        _update(directory, status="ready", current_file=None, error=None)
        logger.info("RAM++ model files ready at %s", directory)
    return directory / MODEL_FILE


def resolve_ram_model_path(configured_path: str | None, models_dir: Path) -> Path:
    if configured_path and configured_path.strip():
        return Path(configured_path.strip()).expanduser()
    return ensure_ram_model_files(models_dir)


def ram_model_status(models_dir: Path, configured_path: str | None = None) -> dict:
    if configured_path and configured_path.strip():
        path = Path(configured_path.strip()).expanduser()
        directory = ram_model_directory(path)
        required = (path, *(directory / name for name in
                    ("tag_embeddings.npy", "ram_tag_list.txt", "ram_tag_list_threshold.txt")))
        try:
            missing = next((file for file in required if not file.is_file()), None)
            return {"status": "error" if missing else "ready", "mode": "custom",
                    "error": f"Model file not found: {missing}" if missing else None}
        except OSError as error:
            return {"status": "error", "mode": "custom", "error": str(error)}
    directory = default_model_directory(Path(models_dir))
    with _state_lock:
        state = dict(_states.get(_key(directory), {}))
    if state.get("status") in ("downloading", "error"):
        return {**state, "mode": "automatic"}
    marker = _read_marker(directory)
    ready = all(_unchanged(directory / file.name, file, marker) for file in REQUIRED_FILES)
    return {"status": "ready" if ready else "idle", "mode": "automatic",
            "downloaded_bytes": sum(file.size for file in REQUIRED_FILES) if ready else 0,
            "total_bytes": sum(file.size for file in REQUIRED_FILES), "error": None}


def prepare_ram_model_in_background(models_dir: Path, configured_path: str | None = None) -> None:
    """Prepare automatic assets after enabling RAM++, without blocking settings."""
    if configured_path and configured_path.strip():
        return
    models_dir = Path(models_dir)
    if ram_model_status(models_dir)["status"] == "ready":
        return
    directory = default_model_directory(models_dir)
    key = _key(directory)
    with _state_lock:
        if key in _workers and _workers[key].is_alive():
            return
        _states[key] = {"status": "downloading", "downloaded_bytes": 0,
                        "total_bytes": sum(file.size for file in REQUIRED_FILES), "error": None}
        def prepare():
            try:
                ensure_ram_model_files(models_dir)
            except Exception:
                logger.exception("RAM++ model download failed; tagging will retry on next use")
        worker = threading.Thread(target=prepare, name="ram-model-download", daemon=True)
        _workers[key] = worker
        worker.start()
