"""Pinned portable Windows assembler for required JPEG SIMD; no system install."""
import argparse
import hashlib
import io
import os
from pathlib import Path
from urllib.request import urlopen
import zipfile

VERSION = "2.16.03"
URL = f"https://www.nasm.us/pub/nasm/releasebuilds/{VERSION}/win64/nasm-{VERSION}-win64.zip"
ARCHIVE_SHA256 = "3ee4782247bcb874378d02f7eab4e294a84d3d15f3f6ee2de2f47a46aa7226e6"
EXE_SHA256 = "a93276636266516421cc9b422f47476c21f7a2949f1ae251556b2f1d33a3be04"
TOOLS = Path(__file__).resolve().parents[2] / "out/tools"


def ensure_windows_nasm(*, offline=False, tools=TOOLS):
    root = tools / f"nasm-{VERSION}"
    binary = root / f"nasm-{VERSION}/nasm.exe"
    if binary.is_file() and hashlib.sha256(binary.read_bytes()).hexdigest() == EXE_SHA256:
        return binary.parent
    if offline:
        raise RuntimeError("Pinned NASM is missing or invalid. Run scripts/rust_port/ensure_nasm.py before an offline build.")
    with urlopen(URL, timeout=60) as response:
        data = response.read()
    if hashlib.sha256(data).hexdigest() != ARCHIVE_SHA256:
        raise ValueError("NASM archive SHA-256 mismatch")
    # Extract only the build executable and its license from the verified ZIP.
    with zipfile.ZipFile(io.BytesIO(data)) as archive:
        executable = archive.read(f"nasm-{VERSION}/nasm.exe")
        if hashlib.sha256(executable).hexdigest() != EXE_SHA256:
            raise ValueError("NASM executable SHA-256 mismatch")
        license_text = archive.read(f"nasm-{VERSION}/LICENSE")
    binary.parent.mkdir(parents=True, exist_ok=True)
    (binary.parent / "LICENSE").write_bytes(license_text)
    binary.write_bytes(executable)
    return binary.parent


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--offline", action="store_true")
    parser.add_argument("--github-path", action="store_true")
    args = parser.parse_args()
    directory = ensure_windows_nasm(offline=args.offline)
    if args.github_path:
        with open(os.environ["GITHUB_PATH"], "a", encoding="utf-8") as file:
            file.write(str(directory) + "\n")
    print(directory)


if __name__ == "__main__":
    main()
