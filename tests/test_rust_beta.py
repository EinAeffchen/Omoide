"""Safety checks for the Phase 7 controller; no app imports or personal data."""
import importlib.util
from contextlib import closing
from pathlib import Path
import sqlite3
import sys
import tempfile
import unittest

import yaml

SCRIPTS = Path(__file__).resolve().parents[1] / "scripts/rust_port"
sys.path.insert(0, str(SCRIPTS))
spec = importlib.util.spec_from_file_location("rust_beta", SCRIPTS / "beta.py")
beta = importlib.util.module_from_spec(spec)
spec.loader.exec_module(beta)


class BetaSafetyTests(unittest.TestCase):
    def test_snapshot_covers_manual_tables_and_only_expected_rating_change(self):
        with tempfile.TemporaryDirectory() as temp:
            db = Path(temp).resolve() / "test.db"
            with closing(sqlite3.connect(db)) as c:
                c.executescript("CREATE TABLE media(id INTEGER, rating INTEGER);"
                                "INSERT INTO media VALUES(1,NULL),(2,4);"
                                "CREATE TABLE timelineevent(id INTEGER,title TEXT);"
                                "INSERT INTO timelineevent VALUES(1,'Manual title');")
            before = beta.snapshot(db)
            self.assertIn("timelineevent", before)
            expected = beta.snapshot(db, before, rating_override=(1, 0))
            with closing(sqlite3.connect(db)) as c:
                c.execute("UPDATE media SET rating=0 WHERE id=1")
                c.commit()
            self.assertEqual(beta.snapshot(db, before), expected)
            with closing(sqlite3.connect(db)) as c:
                c.execute("UPDATE timelineevent SET title='Changed'")
                c.commit()
            self.assertNotEqual(beta.snapshot(db)["timelineevent"], before["timelineevent"])

    def test_forbidden_drive_is_rejected_before_resolving(self):
        for path in ("M:/Full", "m:\\Full", "\\\\?\\M:\\Full", "\\\\.\\M:\\Full"):
            with self.assertRaisesRegex(ValueError, "forbidden"):
                beta.safe_source(Path(path))

    def test_profile_copy_overrides_paths_and_disables_background_writes(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            source = root / "source"
            (source / "database").mkdir(parents=True)
            (source / "config.yaml").write_text(yaml.safe_dump({
                "general": {"data_dir": "/outside", "models_dir": "/outside/models",
                            "write_xmp_sidecars": True, "media_dirs": [{"path": "/outside/media"}]},
                "scan": {"auto_scan": True}, "tagging": {"auto_tagging": True},
                "processors": {"face_processor_active": True},
            }))
            original_config = (source / "config.yaml").read_bytes()
            with closing(sqlite3.connect(source / "database/omoide.db")) as c:
                c.execute("CREATE TABLE probe(value TEXT)")
                c.execute("INSERT INTO probe VALUES ('retained')")
                c.commit()
            target = root / "isolated"
            profile = beta.copy_profile(source, target)
            config = yaml.safe_load((profile / "config.yaml").read_text())
            self.assertEqual(config["general"]["data_dir"], str(profile))
            self.assertEqual(config["general"]["media_dirs"], [])
            self.assertFalse(config["scan"]["auto_scan"])
            self.assertFalse(config["tagging"]["auto_tagging"])
            self.assertFalse(config["processors"]["face_processor_active"])
            self.assertFalse(config["general"]["write_xmp_sidecars"])
            self.assertEqual((source / "config.yaml").read_bytes(), original_config)
            self.assertFalse((source / "bootstrap.yaml").exists())
            with closing(sqlite3.connect(profile / "database/omoide.db")) as c:
                self.assertEqual(c.execute("SELECT value FROM probe").fetchone()[0], "retained")

    def test_online_backup_includes_committed_wal_rows(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            source = root / "source"
            (source / "database").mkdir(parents=True)
            (source / "config.yaml").write_text("{}")
            with closing(sqlite3.connect(source / "database/omoide.db")) as c:
                c.execute("PRAGMA journal_mode=WAL")
                c.execute("CREATE TABLE probe(value TEXT)")
                c.commit()
                c.execute("INSERT INTO probe VALUES ('in-wal')")
                c.commit()
                profile = beta.copy_profile(source, root / "copy")
                with closing(sqlite3.connect(profile / "database/omoide.db")) as copied:
                    self.assertEqual(copied.execute("SELECT value FROM probe").fetchone()[0], "in-wal")


if __name__ == "__main__":
    unittest.main()
