"""Release archive integrity checks (version and changelog tests: `cargo test -p xtask`)."""
import hashlib
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch
import zipfile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts/rust_port"))
import ci_release
import ci_smoke_desktop


class ReleaseArchiveTests(unittest.TestCase):
    def test_windows_download_contains_the_web_bundle_and_runtime(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            stage = root / "build/app"
            (stage / "dist").mkdir(parents=True)
            (stage / "dist/index.html").write_text("complete web bundle")
            (stage / "omoide-desktop.exe").write_bytes(b"native app")
            (stage / "DirectML.dll").write_bytes(b"native runtime")
            installers = root / "build/installers"
            installers.mkdir()
            (installers / "omoide-setup.exe").write_bytes(b"complete installer")
            (root / "build/manifest.json").write_text('{}')
            report = root / "build.json"
            report.write_text(json.dumps({"version":"9.9.9", "target":"x86_64-pc-windows-msvc", "stage":str(stage),
                                          "output":str(stage.parent), "installers":str(installers)}))
            with patch.object(ci_release, "REPO", root), patch.object(ci_release.sys, "platform", "win32"):
                ci_release.collect(report)
            artifacts = root / "out/release"
            archive = next(artifacts.glob("*.zip"))
            with zipfile.ZipFile(archive) as source:
                entries = source.namelist()
            self.assertTrue(any(path.endswith("/dist/index.html") for path in entries))
            self.assertTrue(any(path.endswith("/DirectML.dll") for path in entries))
            self.assertTrue(any(path.endswith("/omoide-desktop.exe") for path in entries))
            for line in next(artifacts.glob("*.sha256")).read_text().splitlines():
                digest, name = line.split("  ", 1)
                self.assertEqual(hashlib.sha256((artifacts / name).read_bytes()).hexdigest(), digest)


class GpuProviderTests(unittest.TestCase):
    TENSORRT, DIRECTML = "TensorrtExecutionProvider", "DmlExecutionProvider"
    COREML, CPU = "CoreMLExecutionProvider", "CPUExecutionProvider"

    def check(self, platform, runtime, providers):
        ci_smoke_desktop.check_providers({"runtime_gpu_providers":runtime, "providers":providers}, platform, packaged=True)

    def test_every_os_offers_what_the_readme_promises(self):
        self.check("win32", [self.TENSORRT, self.DIRECTML], [self.DIRECTML, self.CPU])
        self.check("win32", [self.TENSORRT, self.DIRECTML], [self.TENSORRT, self.DIRECTML, self.CPU])
        self.check("darwin", [self.COREML], [self.COREML, self.CPU])
        self.check("linux", [], [self.CPU])

    def test_losing_the_gpu_fallback_fails_the_release(self):
        for platform, runtime, providers in (
            ("win32", [self.TENSORRT], [self.CPU]),
            ("win32", [self.TENSORRT], [self.TENSORRT, self.CPU]),
            ("win32", [self.DIRECTML], [self.DIRECTML, self.CPU]),
            ("win32", [self.TENSORRT, self.DIRECTML], [self.CPU]),
            ("darwin", [], [self.CPU]),
        ):
            with self.subTest(platform=platform, runtime=runtime, providers=providers), self.assertRaises(RuntimeError):
                self.check(platform, runtime, providers)


if __name__ == "__main__":
    unittest.main()
