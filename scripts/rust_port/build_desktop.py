"""Build/stage the native Rust desktop app; optionally create native installers.

No app imports, user profiles or model weights. Every invocation creates a fresh
output folder. Run on the target OS (cross-compilation is not packaging validation).
"""
import argparse
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tomllib

REPO = Path(__file__).resolve().parents[2]
RUST = REPO / "rust"


def run(command, **kwargs):
    print("+", subprocess.list2cmdline([str(s) for s in command]), flush=True)
    return subprocess.run(command, check=True, **kwargs)


def relocate_macos_libraries(stage):
    """Wheel dylibs may refer to their build machine or original wheel layout."""
    libraries = {p.name: p for p in stage.glob("*.dylib")}
    for name, library in libraries.items():
        dependencies = subprocess.check_output(["otool", "-L", str(library)], text=True).splitlines()[1:]
        run(["install_name_tool", "-id", "@rpath/" + name, str(library)])
        for line in dependencies:
            dependency = line.strip().split(" (", 1)[0]
            basename = Path(dependency).name
            if basename in libraries and basename != name:
                run(["install_name_tool", "-change", dependency, "@loader_path/" + basename, str(library)])
            elif not dependency.startswith(("/System/Library/", "/usr/lib/", "@rpath/" + name)) and basename != name:
                raise ValueError(f"Unbundled macOS dependency: {library}: {dependency}")
        run(["codesign", "--force", "--sign", "-", "--timestamp=none", str(library)])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--skip-web", action="store_true", help="Use the existing size-checked release web bundle")
    parser.add_argument("--offline", action="store_true")
    parser.add_argument("--dev", action="store_true", help="Stage a development binary (release is the default)")
    parser.add_argument("--load-dynamic", action="store_true", help="Use an explicitly supplied ONNX Runtime >= 1.24")
    parser.add_argument("--runtime-dir", type=Path, help="Directory containing ONNX Runtime and provider libraries")
    parser.add_argument("--heif-dir", type=Path, help="Directory containing libheif and its dependent native libraries")
    parser.add_argument("--notices-dir", type=Path, action="append", default=[], help="Additional runtime license/notice directory to bundle (repeatable)")
    parser.add_argument("--output-root", type=Path, default=REPO / "out/desktop")
    parser.add_argument("--formats", help="Native installer formats, e.g. nsis,wix / app,dmg / deb,appimage")
    parser.add_argument("--packager", default="cargo-packager", help="cargo-packager 0.11.8 or npm packager 0.11.2 executable")
    parser.add_argument("--packager-module", type=Path, help="Use the npm packager 0.11.2 structured API (recommended on Windows)")
    parser.add_argument("--result-file", type=Path, help="Write the output paths as JSON for CI (no stdout parsing)")
    args = parser.parse_args()
    if args.load_dynamic and not args.runtime_dir:
        parser.error("--load-dynamic requires --runtime-dir; packages must not depend on a developer's Python installation")
    if sys.platform == "win32" and not args.heif_dir:
        parser.error("Windows packages require --heif-dir (libheif plus all decoder dependencies)")
    if args.formats and args.dev:
        parser.error("Installers require the release build; omit --dev")

    if sys.platform == "win32":
        from ensure_nasm import ensure_windows_nasm
        directory = ensure_windows_nasm(offline=args.offline)
        os.environ["PATH"] = str(directory) + os.pathsep + os.environ.get("PATH", "")

    if not args.skip_web:
        run([sys.executable, str(REPO / "scripts/rust_port/build_web.py"), *(["--offline"] if args.offline else [])])
    public = RUST / "target/dx/omoide-web/release/web/public"
    size = json.loads((public.parent / "size.json").read_text(encoding="utf-8"))
    wasm = public / "assets" / size["wasm"]
    assert hashlib.sha256(wasm.read_bytes()).hexdigest() == size["sha256"], "Stale web size report"
    assert wasm.with_suffix(".wasm.br").stat().st_size <= 3_000_000

    command = ["cargo", "build", "-p", "omoide-desktop", "--locked", "--message-format=json-render-diagnostics"]
    if not args.dev:
        command.append("--release")
    if args.load_dynamic:
        command.extend(["--features", "load-dynamic"])
    if args.offline:
        command.append("--offline")
    completed = run(command, cwd=RUST, stdout=subprocess.PIPE, text=True)
    executable = None
    for line in completed.stdout.splitlines():
        message = json.loads(line)
        if message.get("reason") == "compiler-artifact" and message.get("target", {}).get("name") == "omoide-desktop" and message.get("executable"):
            executable = Path(message["executable"])
    assert executable and executable.is_file(), "Cargo did not produce the desktop executable"

    target = subprocess.check_output(["rustc", "-vV"], cwd=RUST, text=True).split("host: ", 1)[1].splitlines()[0]
    version = tomllib.loads((RUST / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]["package"]["version"]
    output = args.output_root.resolve() / f"{datetime.now(timezone.utc):%Y%m%dT%H%M%S%fZ}-{target}"
    stage = output / "app"
    stage.mkdir(parents=True, exist_ok=False)
    shutil.copy2(executable, stage / executable.name)
    shutil.copytree(public, stage / "dist")
    for name in ("LICENSE.md", "THIRD_PARTY_NOTICES.md", "THIRD_PARTY_LICENSES.md"):
        shutil.copy2(REPO / name, stage / name)
    for index, source in enumerate(args.notices_dir):
        shutil.copytree(source, stage / "licenses" / f"{index}-{source.name}")

    if args.runtime_dir:
        extension = ".dll" if sys.platform == "win32" else ".dylib" if sys.platform == "darwin" else ".so*"
        for source in args.runtime_dir.glob(f"*{extension}"):
            shutil.copy2(source, stage / source.name)
        expected = "onnxruntime.dll" if sys.platform == "win32" else "libonnxruntime.dylib" if sys.platform == "darwin" else "libonnxruntime.so"
        assert (stage / expected).exists(), f"Missing {expected}"
    elif sys.platform == "win32":
        # ort's static Windows build copies its libraries beside the executable: DirectML and
        # the provider for a TensorRT the user installed, which loads the CUDA provider's DLL.
        for name in ("DirectML.dll", "onnxruntime_providers_shared.dll",
                     "onnxruntime_providers_tensorrt.dll", "onnxruntime_providers_cuda.dll"):
            source = executable.parent / name
            assert source.is_file(), f"The static ONNX Runtime build did not provide {name}"
            shutil.copy2(source, stage / name)

    if args.heif_dir:
        extension = "*.dll" if sys.platform == "win32" else "*.dylib" if sys.platform == "darwin" else "*.so*"
        libraries = list(args.heif_dir.glob(extension))
        # Windows reference wheels hash DLL names and import dependencies by those names.
        libraries = [p for p in libraries if p.name.startswith("lib")]
        for source in libraries:
            shutil.copy2(source, stage / source.name)
        name = "libheif.dll" if sys.platform == "win32" else "libheif.1.dylib" if sys.platform == "darwin" else "libheif.so.1"
        if not (stage / name).exists():
            matches = [p for p in libraries if p.name.startswith("libheif")]
            assert len(matches) == 1, f"Cannot select {name}: {matches}"
            shutil.copy2(matches[0], stage / name)

    if sys.platform == "win32":
        system = Path(os.environ.get("SystemRoot", "C:/Windows")) / "System32"
        for name in ("msvcp140.dll", "vcruntime140.dll", "vcruntime140_1.dll"):
            assert (system / name).is_file(), f"Missing Visual C++ redistributable: {name}"
            shutil.copy2(system / name, stage / name)
        if args.load_dynamic:
            assert (stage / "DirectML.dll").is_file(), "Windows runtime must include DirectML.dll"

    if sys.platform == "darwin":
        relocate_macos_libraries(stage)

    app_icon = RUST / "assets/brand/app-icon.png"
    if sys.platform == "darwin":
        # cargo-packager maps PNG pixel sizes to .icns slots; 1024 px exists only as
        # 512@2x, which it selects by an "@2x" file stem ("No matching IconType" otherwise).
        retina_icon = output / "app-icon@2x.png"
        shutil.copy2(app_icon, retina_icon)
        app_icon = retina_icon
    config = json.loads((RUST / "desktop/packager.json").read_text(encoding="utf-8"))
    config.update(version=version, binariesDir=str(stage), outDir=str(output / "installers"), targetTriple=target,
                  licenseFile=str(stage / "LICENSE.md"),
                  icons=[str(RUST / "assets/brand/favicon.ico"), str(app_icon)],
                  resources=[{"src":str(p), "target":p.name} for p in stage.iterdir() if p != stage / executable.name])
    if sys.platform == "darwin":
        # Native libraries are code, not ordinary bundle resources: place them
        # where cargo-packager signs nested code before signing the app.
        config["macos"]["frameworks"] = [str(p) for p in stage.glob("*.dylib")]
        config["resources"] = [r for r in config["resources"] if not r["src"].endswith(".dylib")]
    if args.formats:
        config["formats"] = args.formats.split(",")
    config_path = output / "Packager.json"
    config_path.write_text(json.dumps(config, indent=2) + "\n", encoding="utf-8")
    manifest = {"version":version, "target":target, "development":args.dev, "dynamic_ort":args.load_dynamic,
                "web":size, "files":{str(p.relative_to(stage)):hashlib.sha256(p.read_bytes()).hexdigest() for p in stage.rglob("*") if p.is_file()}}
    (output / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    if args.formats:
        if args.packager_module:
            run(["node", str(REPO / "scripts/rust_port/package_desktop.cjs"), str(args.packager_module.resolve()), str(config_path)], cwd=REPO)
        else:
            run([args.packager, "--config", str(config_path)], cwd=REPO)
    if args.result_file:
        args.result_file.parent.mkdir(parents=True, exist_ok=True)
        args.result_file.write_bytes((json.dumps({"output":str(output), "stage":str(stage), "installers":str(output / "installers"),
                                                "manifest":str(output / "manifest.json"), "target":target, "version":version}) + "\n").encode("utf-8"))
    print(output, flush=True)


if __name__ == "__main__":
    main()
