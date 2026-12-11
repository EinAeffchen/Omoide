"""Frozen reference extraction safety, without Git writes or app imports."""
import io
from pathlib import Path
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts/rust_port"))
import python_reference as reference


def archive_bytes(link=False):
    data = io.BytesIO()
    with tarfile.open(fileobj=data, mode="w") as archive:
        for name in ("app/__init__.py", "alembic.ini"):
            content = b"frozen reference"
            info = tarfile.TarInfo(name)
            info.size = len(content)
            archive.addfile(info, io.BytesIO(content))
        if link:
            info = tarfile.TarInfo("app/link")
            info.type = tarfile.SYMTYPE
            info.linkname = "../../outside"
            archive.addfile(info)
    return data.getvalue()


class ReferenceTests(unittest.TestCase):
    def test_extracts_pinned_source_and_reuses_cache(self):
        with tempfile.TemporaryDirectory() as temporary:
            target = Path(temporary) / "reference"
            with patch.object(reference, "CACHE", target), patch.object(reference.subprocess, "check_output", side_effect=[reference.COMMIT, archive_bytes()]) as git:
                self.assertEqual(reference.ensure_reference(), target)
                self.assertEqual(reference.ensure_reference(), target)
                self.assertEqual(git.call_count, 2)
                self.assertEqual((target / "app/__init__.py").read_bytes(), b"frozen reference")

    def test_rejects_wrong_tag(self):
        with tempfile.TemporaryDirectory() as temporary:
            target = Path(temporary) / "reference"
            with patch.object(reference, "CACHE", target), patch.object(reference.subprocess, "check_output", return_value="0" * 40):
                with self.assertRaisesRegex(ValueError, "pinned commit"):
                    reference.ensure_reference()
            self.assertFalse(target.exists())

    def test_rejects_links_and_leaves_no_reference(self):
        with tempfile.TemporaryDirectory() as temporary:
            target = Path(temporary) / "reference"
            with patch.object(reference, "CACHE", target), patch.object(reference.subprocess, "check_output", side_effect=[reference.COMMIT, archive_bytes(link=True)]):
                with self.assertRaisesRegex(ValueError, "unexpected links"):
                    reference.ensure_reference()
            self.assertFalse(target.exists())

    def test_existing_unknown_directory_is_never_replaced(self):
        with tempfile.TemporaryDirectory() as temporary:
            target = Path(temporary)
            (target / "keep.txt").write_text("keep")
            with patch.object(reference, "CACHE", target):
                with self.assertRaisesRegex(RuntimeError, "reference cache"):
                    reference.ensure_reference()
            self.assertEqual((target / "keep.txt").read_text(), "keep")


if __name__ == "__main__":
    unittest.main()
