"""Test the actual installed/bundled desktop WebView on a hosted runner.

Uses a fresh profile with model downloads/processors disabled. The binary
reports success only after the shared WASM UI renders and its API replies.
"""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

REPO = Path(__file__).resolve().parents[2]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--build-report", type=Path, required=True)
    parser.add_argument("--binary", type=Path, help="Test an already staged binary without installing (local diagnostics)")
    parser.add_argument("--output-root", type=Path, default=REPO / "out/desktop-ci/smoke", help="Fresh diagnostic/profile directory")
    args = parser.parse_args()
    build = json.loads(args.build_report.read_text(encoding="utf-8"))
    output = args.output_root.resolve()
    output.mkdir(parents=True, exist_ok=False)
    installers = Path(build["installers"])
    if args.binary:
        binary = args.binary.resolve(strict=True)
    elif sys.platform == "win32":
        import winreg
        try:
            with winreg.OpenKey(winreg.HKEY_CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Omoide Rust Preview"):
                pass
        except FileNotFoundError:
            pass
        else:
            raise ValueError("A preview is already installed; use --binary for local diagnostics. CI requires a clean runner.")
        packages = list(installers.glob("*-setup.exe"))
        if len(packages) != 1:
            raise ValueError(f"Expected one Windows installer: {packages}")
        install = output / "installed"
        subprocess.run([str(packages[0]), "/S", "/NS", "/D=" + str(install)], check=True, timeout=120)
        binary = install / "omoide-desktop.exe"
    elif sys.platform == "darwin":
        apps = list(installers.glob("*.app"))
        if len(apps) != 1:
            raise ValueError(f"Expected one macOS app bundle: {apps}")
        binary = apps[0] / "Contents/MacOS/omoide-desktop"
    else:
        # The workflow installs the generated deb with apt before this check.
        binary = Path("/usr/bin/omoide-desktop")
    if not binary.is_file():
        raise FileNotFoundError(binary)

    profile = output / "profile"
    profile.mkdir()
    config = {
        "processors":{"image_embedding_processor_active":False, "face_processor_active":False},
        "tagging":{"auto_tagging":False}, "scan":{"auto_scan":False},
        "general":{"enable_people":False, "update_check_repo":None},
    }
    if ffmpeg := shutil.which("ffmpeg"):
        config["general"]["ffmpeg_path"] = ffmpeg
    (profile / "config.yaml").write_bytes(json.dumps(config).encode("utf-8"))
    env = {key:value for key,value in os.environ.items() if not key.upper().startswith("OMOIDE_")
           and key.upper() not in ("IS_DOCKER", "ORT_DYLIB_PATH", "VIRTUAL_ENV")}
    env["RUST_LOG"] = "info"
    cwd = output / "unrelated-working-directory"
    cwd.mkdir()
    report = output / "result.json"
    with (output / "process.log").open("w", encoding="utf-8") as log:
        result = subprocess.run([str(binary), "--config-dir", str(profile), "--smoke-test", str(report)],
                                cwd=cwd, env=env, stdout=log, stderr=log, timeout=90,
                                **({"creationflags":subprocess.CREATE_NO_WINDOW} if sys.platform == "win32" else {}))
    if result.returncode != 0 or not report.is_file():
        raise RuntimeError(f"Native desktop startup failed ({result.returncode}); see {output}")
    state = json.loads(report.read_text(encoding="utf-8"))
    if state != {"status":"passed", "webview_rendered":True}:
        raise RuntimeError(f"Native WebView smoke did not pass: {state}")
    boot = (profile / "logs/boot.log").read_text(encoding="utf-8")
    if "shutdown: tasks cleaned up" not in boot or "launcher: stopped" not in boot:
        raise RuntimeError("The desktop did not cleanly stop its in-process server")
    print(f"PASS: packaged WebView/WASM, API, independent cwd, and graceful shutdown ({build['target']})")


if __name__ == "__main__":
    main()
