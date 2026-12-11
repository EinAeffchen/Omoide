"""Small, testable helpers for the hosted Rust release workflow. No app imports."""
import argparse
import contextlib
import ctypes
import hashlib
import importlib.metadata
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import tomllib
from urllib.request import urlopen, Request
import zipfile

REPO = Path(__file__).resolve().parents[2]


def output(values):
    for key, value in values.items():
        print(f"{key}={value}")
    if target := os.environ.get("GITHUB_OUTPUT"):
        with open(target, "a", encoding="utf-8") as file:
            for key, value in values.items():
                if "\n" in str(value) or "\r" in str(value):
                    raise ValueError("Multiline CI output is not supported")
                file.write(f"{key}={value}\n")


def metadata():
    sys.path.insert(0, str(REPO / "scripts"))
    import release
    version = release.check_versions()
    ref = os.environ.get("GITHUB_REF", "")
    if ref.startswith("refs/tags/") and ref != f"refs/tags/v{version}":
        raise ValueError(f"Release tag {ref} does not match workspace version {version}")
    repository = os.environ.get("GITHUB_REPOSITORY", "EinAeffchen/Omoide").lower()
    if not re.fullmatch(r"[a-z0-9_.-]+/[a-z0-9_.-]+", repository):
        raise ValueError("Invalid GitHub repository name")
    output({"version":version, "image":f"ghcr.io/{repository}-rust"})


def install_toolchain():
    toolchain = tomllib.loads((REPO / "rust/rust-toolchain.toml").read_text(encoding="utf-8"))["toolchain"]
    command = ["rustup", "toolchain", "install", toolchain["channel"], "--profile", "minimal"]
    for component in toolchain.get("components", []):
        command.extend(["--component", component])
    for target in toolchain.get("targets", []):
        command.extend(["--target", target])
    subprocess.run(command, check=True)


def install_web_tools():
    if sys.platform != "linux":
        raise ValueError("The shared web job runs on Ubuntu x86_64")
    tools = REPO / "out/tools/ci-web"
    tools.mkdir(parents=True, exist_ok=True)
    # Same official archives and digest pins as rust/Dockerfile.
    archives = [
        ("https://github.com/DioxusLabs/dioxus/releases/download/v0.7.11/dx-x86_64-unknown-linux-gnu.tar.gz",
         "44c195b7e73951c722ca0a87d6acef2b7ccf2cb7910fbb8cd1f0f7fd9f15cf04"),
        ("https://github.com/WebAssembly/binaryen/releases/download/version_133/binaryen-version_133-x86_64-linux.tar.gz",
         "2dc9c7813f5375db93d96ead4b78222fcc3e2677bbb832297af4797782a37489"),
    ]
    for index, (url, expected) in enumerate(archives):
        archive = tools / f"tool-{index}.tar.gz"
        with urlopen(Request(url, headers={"User-Agent":"Omoide-release-build"}), timeout=120) as response, archive.open("wb") as file:
            shutil.copyfileobj(response, file)
        if hashlib.sha256(archive.read_bytes()).hexdigest() != expected:
            raise ValueError(f"Tool checksum mismatch: {url}")
        with tarfile.open(archive) as source:
            source.extractall(tools, filter="data")
    dx = tools / "dx"
    binaryen = tools / "binaryen-version_133/bin"
    if not dx.is_file() or not (binaryen / "wasm-opt").is_file():
        raise ValueError("Unexpected web tool archive layout")
    with open(os.environ["GITHUB_PATH"], "a", encoding="utf-8") as file:
        file.write(f"{tools}\n{binaryen}\n")
    with open(os.environ["GITHUB_ENV"], "a", encoding="utf-8") as file:
        file.write(f"DX={dx}\n")


def native_libraries(expected_target):
    host = subprocess.check_output(["rustc", "-vV"], cwd=REPO / "rust", text=True).split("host: ", 1)[1].splitlines()[0]
    if host != expected_target:
        raise ValueError(f"Runner has target {host}; expected {expected_target}")
    distribution = importlib.metadata.distribution("pillow-heif")
    if distribution.version != "1.8.1":
        raise ValueError("Expected the pinned pillow-heif 1.8.1 native libraries")
    files = [Path(distribution.locate_file(file)) for file in distribution.files]
    libraries = [file for file in files if file.name.startswith("libheif") and
                 (file.name.endswith((".dll", ".dylib")) or ".so" in file.name)]
    parents = {file.parent for file in libraries}
    if len(parents) != 1:
        raise ValueError(f"Cannot identify the wheel's libheif directory: {libraries}")
    native = REPO / "out/desktop-ci/native"
    notices = REPO / "out/desktop-ci/notices"
    native.mkdir(parents=True, exist_ok=False)
    notices.mkdir(parents=True, exist_ok=False)
    for source in next(iter(parents)).iterdir():
        if source.name.startswith("lib") and source.is_file() and (source.name.endswith((".dll", ".dylib")) or ".so" in source.name):
            shutil.copy2(source, native / source.name)
    if sys.platform == "linux":
        # Auditwheel libraries are copied out of their original wheel layout.
        # Keep every hashed dependency beside libheif and make that lookup explicit.
        for library in native.iterdir():
            subprocess.run(["patchelf", "--set-rpath", "$ORIGIN", str(library)], check=True)
            dependencies = subprocess.check_output(["ldd", str(library)], text=True)
            if "not found" in dependencies:
                raise ValueError(f"Unresolved native dependency for {library}: {dependencies}")
    primary = native / libraries[0].name
    with contextlib.ExitStack() as stack:
        if sys.platform == "win32":
            stack.enter_context(os.add_dll_directory(str(native)))
        library = ctypes.CDLL(str(primary))
        library.heif_get_version.restype = ctypes.c_char_p
        version = library.heif_get_version().decode("utf-8")
    if version != "1.23.6":
        raise ValueError(f"Expected reference libheif 1.23.6; found {version}")
    for source in files:
        if source.is_file() and ("licenses" in source.parts or source.name.upper().startswith(("LICENSE", "COPYING", "NOTICE"))):
            shutil.copy2(source, notices / source.name)
    if not list(notices.iterdir()):
        raise ValueError("Native runtime license/notice files are missing")
    output({"heif_dir":native, "notices_dir":notices, "heif_version":version})


def collect(report_path, destination=None):
    report = json.loads(report_path.read_text(encoding="utf-8"))
    destination = destination or REPO / "out/release"
    destination.mkdir(parents=True, exist_ok=False)
    stem = f"omoide-rust-{report['version']}-{report['target']}"
    output_dir, stage = Path(report["output"]), Path(report["stage"])
    installers = Path(report["installers"])
    extensions = (".exe", ".msi", ".deb", ".AppImage", ".dmg")
    assets = [path for path in installers.iterdir() if path.is_file() and path.name.endswith(extensions)]
    if not assets:
        raise ValueError("No native installer was produced")
    for asset in assets:
        suffix = "-setup.exe" if asset.suffix == ".exe" else asset.suffix
        shutil.copy2(asset, destination / (stem + suffix))
    if sys.platform == "win32":
        with zipfile.ZipFile(destination / (stem + ".zip"), "w", compression=zipfile.ZIP_DEFLATED) as archive:
            for path in sorted(stage.rglob("*")):
                if path.is_file():
                    archive.write(path, Path(stem) / path.relative_to(stage))
    elif sys.platform == "darwin":
        apps = list(installers.glob("*.app"))
        if len(apps) != 1:
            raise ValueError(f"Expected one macOS app bundle: {apps}")
        subprocess.run(["codesign", "--verify", "--deep", "--strict", str(apps[0])], check=True)
        subprocess.run(["ditto", "-c", "-k", "--keepParent", str(apps[0]), str(destination / (stem + ".app.zip"))], check=True)
    else:
        with tarfile.open(destination / (stem + ".tar.gz"), "w:gz") as archive:
            archive.add(stage, arcname=stem)
    shutil.copy2(output_dir / "manifest.json", destination / (stem + ".manifest.json"))
    checksums = [f"{hashlib.sha256(path.read_bytes()).hexdigest()}  {path.name}" for path in sorted(destination.iterdir())]
    (destination / (stem + ".sha256")).write_bytes(("\n".join(checksums) + "\n").encode("utf-8"))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("metadata")
    commands.add_parser("toolchain")
    commands.add_parser("web-tools")
    native = commands.add_parser("native-libraries")
    native.add_argument("--expected-target", required=True)
    collector = commands.add_parser("collect")
    collector.add_argument("--build-report", type=Path, required=True)
    collector.add_argument("--output-dir", type=Path)
    args = parser.parse_args()
    if args.command == "metadata": metadata()
    elif args.command == "toolchain": install_toolchain()
    elif args.command == "web-tools": install_web_tools()
    elif args.command == "native-libraries": native_libraries(args.expected_target)
    elif args.command == "collect": collect(args.build_report, args.output_dir)


if __name__ == "__main__":
    main()
