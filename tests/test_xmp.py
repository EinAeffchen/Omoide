"""Run with python -m unittest discover -s tests."""
import io
import os
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch
import xml.etree.ElementTree as ET

from PIL import Image
from sqlmodel import Session, SQLModel, create_engine

from app.models import ExifData, Media, Person, PersonMediaLink, Tag
from app.xmp import NS, coordinate, export_sidecar, import_sidecar, link_derivatives, q, read_tree, sidecar_path, values


class XmpTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.directory = Path(self.temp.name)
        # Keep configuration bootstrap and logs isolated from the real profile.
        self.env = patch.dict(os.environ, {"APPDATA": str(self.directory), "XDG_CONFIG_HOME": str(self.directory)})
        self.env.start()
        self.addCleanup(self.env.stop)
        from app.config import settings
        from app.config.schema import GeneralSettings
        general = GeneralSettings(data_dir=self.directory, media_dirs=[{"path": str(self.directory)}])
        self.config = patch.object(settings, "general", general)
        self.config.start()
        self.addCleanup(self.config.stop)
        self.engine = create_engine("sqlite://")
        SQLModel.metadata.create_all(self.engine)
        self.session = Session(self.engine)
        self.addCleanup(self.engine.dispose)
        self.addCleanup(self.session.close)
        self.media = self.add_media("photo.nef")

    def add_media(self, name):
        path = self.directory / name
        path.write_bytes(b"original file bytes")
        media = Media(path=str(path), filename=name, size=path.stat().st_size)
        self.session.add(media)
        self.session.commit()
        return media

    def write(self, body):
        path = Path(self.media.path + ".xmp")
        namespaces = " ".join(f'xmlns:{p}="{uri}"' for p, uri in NS.items())
        path.write_text(f'<x:xmpmeta {namespaces}><rdf:RDF><rdf:Description>{body}</rdf:Description></rdf:RDF></x:xmpmeta>', encoding="utf-8")
        return path

    def test_import_refresh_and_local_tag_ownership(self):
        self.media.tags.append(Tag(name="local"))
        path = self.write('<xmp:Rating>4</xmp:Rating><xmp:Label>Red</xmp:Label><dc:title><rdf:Alt><rdf:li xml:lang="ja">別</rdf:li><rdf:li xml:lang="x-default">Title</rdf:li></rdf:Alt></dc:title><dc:description>Description</dc:description><dc:subject><rdf:Bag><rdf:li>travel</rdf:li></rdf:Bag></dc:subject><lr:hierarchicalSubject><rdf:Bag><rdf:li>Places|Tokyo</rdf:li></rdf:Bag></lr:hierarchicalSubject><exif:GPSLatitude>35,30N</exif:GPSLatitude><exif:GPSLongitude>139,45E</exif:GPSLongitude>')
        self.assertTrue(import_sidecar(self.session, self.media))
        self.session.commit()
        self.assertTrue(self.media.is_favorite)
        self.assertEqual((self.media.title, self.media.description, self.media.label), ("Title", "Description", "Red"))
        self.assertEqual((self.media.exif.lat, self.media.exif.lon), (35.5, 139.75))
        self.assertEqual({t.name for t in self.media.tags}, {"local", "travel", "Places|Tokyo"})
        self.assertFalse(import_sidecar(self.session, self.media))
        old_stamp = path.stat().st_mtime_ns
        self.write('<xmp:Rating>-1</xmp:Rating><dc:subject><rdf:Bag><rdf:li>new</rdf:li></rdf:Bag></dc:subject>')
        os.utime(path, ns=(old_stamp + 1000000, old_stamp + 1000000))
        self.assertTrue(import_sidecar(self.session, self.media))
        self.assertFalse(self.media.is_favorite)
        self.assertEqual(self.media.rating, -1)
        self.assertIsNone(self.media.title)
        self.assertEqual({t.name for t in self.media.tags}, {"local", "new"})

    def test_export_people_places_preserves_unknown_and_original(self):
        original = Path(self.media.path).read_bytes()
        path = self.write('<xmp:CreatorTool>Tinge</xmp:CreatorTool><xmpMM:DerivedFrom stRef:documentID="source"/>')
        self.media.is_favorite = True
        self.media.rating = 5
        self.media.tags.append(Tag(name="landscape"))
        self.media.exif = ExifData(lat=-35.5, lon=139.75, city="Tokyo", country="Japan")
        person = Person(name="Alice & Bob", appearance_count=1)
        self.session.add(person)
        self.session.flush()
        self.session.add(PersonMediaLink(person_id=person.id, media_id=self.media.id))
        self.session.flush()
        export_sidecar(self.session, self.media)
        root = read_tree(path)
        self.assertEqual(values(root, "xmp:CreatorTool"), ["Tinge"])
        self.assertIsNotNone(root.find(".//xmpMM:DerivedFrom", NS))
        self.assertIn("People|Alice & Bob", values(root, "lr:hierarchicalSubject"))
        self.assertIn("Alice & Bob", values(root, "dc:subject"))
        self.assertEqual(values(root, "Iptc4xmpExt:PersonInImage"), ["Alice & Bob"])
        self.assertEqual(values(root, "photoshop:City"), ["Tokyo"])
        self.assertEqual(values(root, "photoshop:Country"), ["Japan"])
        self.assertEqual(values(root, "Iptc4xmpCore:Location"), ["Tokyo"])
        self.assertEqual(coordinate(values(root, "exif:GPSLatitude")[0], True), -35.5)
        self.assertEqual(Path(self.media.path).read_bytes(), original)
        self.assertFalse(import_sidecar(self.session, self.media))
        stamp = path.stat().st_mtime_ns
        export_sidecar(self.session, self.media)
        self.assertEqual(path.stat().st_mtime_ns, stamp)

    def test_malformed_sidecar_is_never_overwritten(self):
        path = Path(self.media.path + ".xmp")
        path.write_bytes(b"not XML")
        with self.assertRaises(ET.ParseError):
            export_sidecar(self.session, self.media)
        self.assertEqual(path.read_bytes(), b"not XML")

    def test_read_only_export(self):
        from app.config import settings
        settings.general.media_dirs[0].read_only = True
        with self.assertRaises(PermissionError):
            export_sidecar(self.session, self.media)
        self.assertFalse(Path(self.media.path + ".xmp").exists())

    def test_attribute_form_and_stem_sidecar(self):
        path = self.directory / "photo.xmp"
        path.write_text(f'<rdf:RDF xmlns:rdf="{NS["rdf"]}" xmlns:xmp="{NS["xmp"]}"><rdf:Description xmp:Rating="-1" xmp:Label="Blue" /></rdf:RDF>')
        self.assertEqual(sidecar_path(self.media.path), path)
        import_sidecar(self.session, self.media)
        self.assertEqual((self.media.rating, self.media.label), (-1, "Blue"))

    def test_invalid_gps_rolls_back_entire_import(self):
        self.write('<xmp:Rating>5</xmp:Rating><exif:GPSLatitude>NaN</exif:GPSLatitude><exif:GPSLongitude>12E</exif:GPSLongitude>')
        with self.assertRaises(ValueError):
            with self.session.begin_nested():
                import_sidecar(self.session, self.media)
        self.assertFalse(self.media.is_favorite)
        self.assertIsNone(self.media.xmp_state)

    def test_gps_formats(self):
        for text, lat, expected in [("35,30,0N", True, 35.5), ("139.75E", False, 139.75), ("-12.5", True, -12.5), ("0,30W", False, -0.5)]:
            self.assertEqual(coordinate(text, lat), expected)
        for text in ("91N", "NaN", "12,60N", "12E"):
            with self.assertRaises(ValueError):
                coordinate(text, True)

    def test_derivative_linking_and_ambiguity(self):
        jpeg = self.add_media("photo.jpg")
        explicit = self.add_media("edited.jpg")
        explicit.xmp_state = {"derived_filePath": "photo.nef"}
        link_derivatives(self.session)
        self.assertEqual(jpeg.derived_from_id, self.media.id)
        self.assertEqual(explicit.derived_from_id, self.media.id)
        self.add_media("photo.arw")
        link_derivatives(self.session)
        self.assertIsNone(jpeg.derived_from_id)
        self.assertEqual(explicit.derived_from_id, self.media.id)

    def test_raw_preview_uses_embedded_jpeg(self):
        from app.raw import open_image
        buffer = io.BytesIO()
        Image.new("RGB", (80, 40)).save(buffer, format="JPEG")
        raw = unittest.mock.MagicMock()
        raw.__enter__.return_value.extract_thumb.return_value = SimpleNamespace(data=buffer.getvalue())
        with patch("rawpy.imread", return_value=raw):
            with open_image(self.media.path) as image:
                self.assertEqual(image.size, (80, 40))
        self.assertEqual(Path(self.media.path).read_bytes(), b"original file bytes")

    def test_legacy_raw_gps_goes_to_sidecar(self):
        from app.media_files import update_exif_gps
        update_exif_gps(self.media.path, 139.75, 35.5)
        self.assertEqual(Path(self.media.path).read_bytes(), b"original file bytes")
        self.assertEqual(values(read_tree(sidecar_path(self.media.path)), "exif:GPSLatitude"), ["35.5"])

    def test_scan_refreshes_existing_media_without_reprocessing_original(self):
        from app.models import ProcessingTask
        from app.tasks.scan import run_scan
        self.write('<xmp:Rating>3</xmp:Rating>')
        task = ProcessingTask(task_type="scan", status="pending")
        self.session.add(task)
        self.session.commit()
        with patch("app.database.engine", self.engine):
            run_scan(task.id)
        self.session.expire_all()
        self.assertEqual(self.media.rating, 3)
        self.assertFalse(self.media.faces_extracted)
        self.assertEqual(self.session.get(ProcessingTask, task.id).status, "completed")

    def test_local_launch_passes_path_as_one_literal_argument(self):
        from app.api.media.desktop import open_in_tinge
        from app.config import settings
        from fastapi import HTTPException
        from starlette.requests import Request
        settings.general.tinge_executable = "C:/Program Files/Tinge/tinge-app.exe"
        settings.general.is_docker = False
        request = Request({"type": "http", "client": ("127.0.0.1", 1234), "headers": []})
        with patch("app.api.media.desktop.subprocess.Popen") as launch:
            open_in_tinge(self.media.id, request, self.session)
        launch.assert_called_once_with([settings.general.tinge_executable, str(Path(self.media.path).resolve())], shell=False)
        remote = Request({"type": "http", "client": ("192.0.2.1", 1234), "headers": []})
        with self.assertRaises(HTTPException) as raised:
            open_in_tinge(self.media.id, remote, self.session)
        self.assertEqual(raised.exception.status_code, 403)

    def test_tag_edits_automatically_refresh_sidecar(self):
        from app.api.tags import attach_tag_to_media, remove_tag_from_media, remove_tag
        from app.config import settings
        settings.general.write_xmp_sidecars = True
        tag = Tag(name="travel")
        self.session.add(tag)
        self.session.commit()
        tag_id = tag.id
        attach_tag_to_media(self.media.id, tag_id, self.session)
        self.assertEqual(values(read_tree(sidecar_path(self.media.path)), "dc:subject"), ["travel"])
        remove_tag_from_media(self.media.id, tag_id, self.session)
        self.assertEqual(values(read_tree(sidecar_path(self.media.path)), "dc:subject"), [])
        attach_tag_to_media(self.media.id, tag_id, self.session)
        remove_tag(tag_id, self.session)
        self.assertEqual(values(read_tree(sidecar_path(self.media.path)), "dc:subject"), [])

    def test_migration_upgrade_is_idempotent_and_reversible(self):
        import importlib.util
        import sqlalchemy as sa
        from alembic.migration import MigrationContext
        from alembic.operations import Operations
        spec = importlib.util.spec_from_file_location("xmp_migration", Path(__file__).parents[1] / "alembic/versions/e8f9a0b1c2d3_add_xmp_interop.py")
        migration = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(migration)
        engine = create_engine("sqlite://")
        self.addCleanup(engine.dispose)
        with engine.begin() as connection:
            connection.exec_driver_sql("CREATE TABLE media (id INTEGER PRIMARY KEY, path TEXT)")
            connection.exec_driver_sql("INSERT INTO media VALUES (1, 'kept.nef')")
            context = MigrationContext.configure(connection)
            with Operations.context(context):
                migration.upgrade()
                migration.upgrade()
                self.assertIn("xmp_state", {c["name"] for c in sa.inspect(connection).get_columns("media")})
                migration.downgrade()
                self.assertEqual(connection.exec_driver_sql("SELECT path FROM media").scalar(), "kept.nef")


if __name__ == "__main__":
    unittest.main()
