"""The Python app as a contract-tool target (rust/tools/contract, PLAN P4-2).

    python -I scripts/rust_port/contract_python_server.py <root> <port>

Serves the profile copy at <root> (made by contract_profile.py) the way
record_api.py's TestClient sees the app: no lifespan, but migrations, vec
tables, processors and the startup task cleanup run first, and the built
React app is the static dir. Replaying the recordings against it checks the
tool itself and shows which fields change between runs.

Task launches follow the request header `X-Omoide-Contract-Tasks`: `skip`
records the task without running it (record_api.py's patched
`_run_task_guarded`), `run` runs it.
"""

from __future__ import annotations

import contextvars
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _isolate import REPO_ROOT, assert_isolated, isolate  # noqa: E402

SKIP_TASKS = contextvars.ContextVar("skip_tasks", default=False)


def main() -> int:
    root, port = Path(sys.argv[1]).resolve(), int(sys.argv[2])
    isolate(root)
    import app.api  # noqa: F401  (import order avoids the app.tasks cycle)
    import uvicorn
    from alembic import command
    from alembic.config import Config

    import app.tasks.common as task_common
    from app.config import settings
    from app.database import ensure_vec_tables
    from app.main import _cleanup_tasks_on_startup, app
    from app.processor_registry import load_processors

    assert_isolated(root)
    cfg = Config(str(REPO_ROOT / "alembic.ini"))
    cfg.set_main_option("script_location", str(REPO_ROOT / "alembic"))
    command.upgrade(cfg, "head")
    ensure_vec_tables()
    load_processors()
    _cleanup_tasks_on_startup()
    if (REPO_ROOT / "frontend" / "dist" / "index.html").is_file():
        settings.general.static_dir = REPO_ROOT / "frontend" / "dist"

    original = task_common._run_task_guarded

    def guarded(*args, **kwargs):
        if SKIP_TASKS.get():
            return None
        return original(*args, **kwargs)

    task_common._run_task_guarded = guarded

    async def contract_app(scope, receive, send):
        # Pure ASGI, so background tasks run inside this context.
        token = None
        if scope["type"] == "http":
            headers = dict(scope.get("headers") or [])
            mode = headers.get(b"x-omoide-contract-tasks", b"").decode()
            token = SKIP_TASKS.set(mode == "skip")
        try:
            await app(scope, receive, send)
        finally:
            if token is not None:
                SKIP_TASKS.reset(token)

    uvicorn.run(contract_app, host="127.0.0.1", port=port, lifespan="off", log_level="warning")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
