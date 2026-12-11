"""Verify portable assembler provisioning without downloads or execution."""
import hashlib
import io
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts/rust_port"))
import ensure_nasm


class AssemblerTests(unittest.TestCase):
    def test_verified_install_and_offline_cache(self):
        executable = b"test assembler bytes, never executed"
        data = io.BytesIO()
        with zipfile.ZipFile(data, "w") as archive:
            archive.writestr(f"nasm-{ensure_nasm.VERSION}/nasm.exe", executable)
            archive.writestr(f"nasm-{ensure_nasm.VERSION}/LICENSE", b"license")
        payload = data.getvalue()
        with tempfile.TemporaryDirectory() as temporary:
            with patch.object(ensure_nasm, "ARCHIVE_SHA256", hashlib.sha256(payload).hexdigest()), \
                 patch.object(ensure_nasm, "EXE_SHA256", hashlib.sha256(executable).hexdigest()), \
                 patch.object(ensure_nasm, "urlopen", return_value=io.BytesIO(payload)) as download:
                directory = ensure_nasm.ensure_windows_nasm(tools=Path(temporary))
                self.assertEqual((directory / "nasm.exe").read_bytes(), executable)
                self.assertEqual((directory / "LICENSE").read_bytes(), b"license")
                self.assertEqual(ensure_nasm.ensure_windows_nasm(tools=Path(temporary), offline=True), directory)
                download.assert_called_once()

    def test_bad_checksum_cannot_extract_or_execute(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            with patch.object(ensure_nasm, "urlopen", return_value=io.BytesIO(b"not the pinned archive")):
                with self.assertRaisesRegex(ValueError, "SHA-256"):
                    ensure_nasm.ensure_windows_nasm(tools=root)
            self.assertEqual(list(root.iterdir()), [])

    def test_missing_or_corrupt_offline_cache_never_downloads(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            with patch.object(ensure_nasm, "urlopen") as download:
                with self.assertRaises(RuntimeError):
                    ensure_nasm.ensure_windows_nasm(tools=root, offline=True)
                binary = root / f"nasm-{ensure_nasm.VERSION}/nasm-{ensure_nasm.VERSION}/nasm.exe"
                binary.parent.mkdir(parents=True)
                binary.write_bytes(b"corrupted cache")
                with self.assertRaises(RuntimeError):
                    ensure_nasm.ensure_windows_nasm(tools=root, offline=True)
                download.assert_not_called()


if __name__ == "__main__":
    unittest.main()
