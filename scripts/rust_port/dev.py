"""Local build/run helper for the Rust app, used by the Makefile `rust-*` targets.

Works the same from cmd, PowerShell and Git Bash: it puts the pinned web tools
from `out/tools/` on PATH (when present) and calls the existing build scripts.
No app imports. `run` opens the default profile (the dev profile) unless
`--config-dir` names another one.

  python scripts/rust_port/dev.py tools              show which build tools were found
  python scripts/rust_port/dev.py web [--release]    build the web frontend (debug: fast, unoptimized)
  python scripts/rust_port/dev.py desktop [--dev] [--skip-web]
                                                     build and stage the desktop app in out/desktop/
  python scripts/rust_port/dev.py run [--web-dev] [--config-dir DIR]
                                                     start the newest staged desktop app
  python scripts/rust_port/dev.py check              WASM clippy + omoide-web unit tests
"""
import argparse
import os
from pathlib import Path
import shutil
import subprocess
import sys

REPO = Path(__file__).resolve().parents[2]
RUST = REPO / "rust"
WEB = RUST / "crates/omoide-web"
TOOLS = REPO / "out/tools"
DEBUG_PUBLIC = RUST / "target/dx/omoide-web/debug/web/public"
EXE = "omoide-desktop.exe" if sys.platform == "win32" else "omoide-desktop"


def tool_dirs():
    """Pinned tool folders unpacked under out/tools (see PLAN.md §4.0)."""
    patterns = ["dioxus-*", "wasm-bindgen-*/wasm-bindgen-*", "binaryen-*/binaryen-version_*/bin", "nasm-*/nasm-*"]
    found = []
    for pattern in patterns:
        found.extend(sorted(p for p in TOOLS.glob(pattern) if p.is_dir()))
    return found


def environment():
    env = os.environ.copy()
    env["PATH"] = os.pathsep.join([*map(str, tool_dirs()), env.get("PATH", "")])
    return env


ENV = environment()


def run(command, **kwargs):
    print("+", subprocess.list2cmdline([str(c) for c in command]), flush=True)
    return subprocess.run([str(c) for c in command], check=True, env=ENV, **kwargs)


def which(name):
    return shutil.which(name, path=ENV["PATH"])


def cmd_tools(_):
    missing = False
    for name in ("cargo", "rustc", "dx", "wasm-bindgen", "wasm-opt", "nasm", "node"):
        path = which(name)
        missing |= path is None and name != "node"
        print(f"{name:13} {path or 'NOT FOUND'}")
    runtime, heif = windows_native_dirs()
    if sys.platform == "win32":
        print(f"{'onnxruntime':13} {runtime or 'NOT FOUND (static ONNX build needs MSVC >= 14.40)'}")
        print(f"{'libheif':13} {heif or 'NOT FOUND (set HEIF_DIR)'}")
    if missing:
        sys.exit("Missing build tools: install the versions pinned in docs/rust-port/PLAN.md §4.0 or unpack them under out/tools/.")


def windows_native_dirs():
    """Native DLL sources for this Windows dev machine (rust/desktop/README.md)."""
    venv = REPO / ".venv/Lib/site-packages"
    runtime = Path(os.environ["ORT_DIR"]) if os.environ.get("ORT_DIR") else venv / "onnxruntime/capi"
    heif = Path(os.environ["HEIF_DIR"]) if os.environ.get("HEIF_DIR") else venv
    runtime = runtime if (runtime / "onnxruntime.dll").is_file() else None
    heif = heif if any(heif.glob("libheif*.dll")) else None
    return runtime, heif


def cmd_web(args):
    if args.release:
        run([sys.executable, REPO / "scripts/rust_port/build_web.py"])
    else:
        run([which("dx") or "dx", "build", "--package", "omoide-web", "--platform", "web"], cwd=WEB)
        print(f"Debug web build: {DEBUG_PUBLIC}")


def cmd_desktop(args):
    command = [sys.executable, REPO / "scripts/rust_port/build_desktop.py"]
    if args.dev:
        command.append("--dev")
    if args.skip_web:
        command.append("--skip-web")
    if sys.platform == "win32":
        runtime, heif = windows_native_dirs()
        if not heif:
            sys.exit("Windows builds need libheif DLLs: run `uv sync` (pillow-heif) or set HEIF_DIR.")
        command += ["--heif-dir", heif]
        notices = sorted(heif.glob("pillow_heif-*.dist-info/licenses"))
        if notices:
            command += ["--notices-dir", notices[-1]]
        if runtime and os.environ.get("ORT_STATIC") != "1":
            command += ["--load-dynamic", "--runtime-dir", runtime]
    run(command, cwd=REPO)
    print(f"Staged app: {newest_app()}")


def newest_app():
    apps = sorted((REPO / "out/desktop").glob(f"*/app/{EXE}"), key=lambda p: p.stat().st_mtime)
    return apps[-1] if apps else None


def cmd_run(args):
    app = newest_app()
    if not app:
        sys.exit("No staged desktop app in out/desktop/. Build one with `make rust-desktop`.")
    command = [app]
    if args.web_dev:
        if not (DEBUG_PUBLIC / "index.html").is_file():
            sys.exit("No debug web build. Run `make rust-web` first.")
        command += ["--static-dir", DEBUG_PUBLIC]
    if args.config_dir:
        command += ["--config-dir", args.config_dir]
    print(f"Starting {app.parent.parent.name}" + (" with the debug web build" if args.web_dev else ""), flush=True)
    run(command, cwd=app.parent)


def cmd_check(_):
    run(["cargo", "clippy", "-p", "omoide-web", "--target", "wasm32-unknown-unknown", "--locked", "--", "-D", "warnings"], cwd=RUST)
    run(["cargo", "test", "-p", "omoide-web", "--lib", "--locked"], cwd=RUST)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)
    sub.add_parser("tools").set_defaults(func=cmd_tools)
    web = sub.add_parser("web")
    web.add_argument("--release", action="store_true", help="Size-checked release bundle (used by desktop packages)")
    web.set_defaults(func=cmd_web)
    desktop = sub.add_parser("desktop")
    desktop.add_argument("--dev", action="store_true", help="Development executable (faster to build)")
    desktop.add_argument("--skip-web", action="store_true", help="Reuse the existing release web bundle")
    desktop.set_defaults(func=cmd_desktop)
    run_parser = sub.add_parser("run")
    run_parser.add_argument("--web-dev", action="store_true", help="Serve the debug web build instead of the bundled one")
    run_parser.add_argument("--config-dir", help="Use another configuration directory (default: the OS app config folder)")
    run_parser.set_defaults(func=cmd_run)
    sub.add_parser("check").set_defaults(func=cmd_check)
    args = parser.parse_args()
    try:
        args.func(args)
    except subprocess.CalledProcessError as error:
        sys.exit(error.returncode)
    except KeyboardInterrupt:
        pass


if __name__ == "__main__":
    main()
