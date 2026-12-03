"""Coverage, learned cutoffs, and persistent manual decisions."""
import importlib.util
import importlib
import os
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch, Mock

import numpy as np
from PIL import Image
from sqlalchemy import inspect, text
from sqlmodel import SQLModel, Session, create_engine, select


class TagDetectionTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.profile = tempfile.TemporaryDirectory()
        cls.addClassCleanup(cls.profile.cleanup)
        environment = patch.dict(os.environ, {"APPDATA": cls.profile.name,
                                              "XDG_CONFIG_HOME": cls.profile.name})
        environment.start()
        cls.addClassCleanup(environment.stop)
        from app import tagging, tagging_features, tagging_service
        tags = importlib.import_module("app.api.tags")
        from app.config import settings
        from app.models import Media, MediaTagFeedback, MediaTagLink, Tag, TaggingFeature
        cls.math, cls.features, cls.service, cls.api = tagging, tagging_features, tagging_service, tags
        cls.settings = settings
        cls.Media, cls.Feedback, cls.Link, cls.Tag, cls.Feature = Media, MediaTagFeedback, MediaTagLink, Tag, TaggingFeature

    def setUp(self):
        self.engine = create_engine("sqlite://")
        SQLModel.metadata.create_all(self.engine)
        self.session = Session(self.engine)
        self.addCleanup(self.engine.dispose)
        self.addCleanup(self.session.close)
        with self.engine.begin() as connection:
            connection.execute(text("CREATE TABLE media_embeddings(media_id INTEGER PRIMARY KEY,embedding BLOB)"))
            connection.execute(text("CREATE TABLE scene_embeddings(scene_id INTEGER PRIMARY KEY,media_id INTEGER,embedding BLOB)"))
        self.directory = tempfile.TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        self.sidecar = patch("app.xmp.sync_sidecar")
        self.sidecar.start()
        self.addCleanup(self.sidecar.stop)

    def media(self, name="photo.jpg", **fields):
        media = self.Media(path=str(Path(self.directory.name) / name), filename=name, size=1, **fields)
        self.session.add(media)
        self.session.commit()
        return media

    def prediction(self, value=0.9, threshold=0.25):
        return self.service.TagPrediction(value, threshold, "test-model")

    def test_full_view_keeps_both_edges(self):
        pixels = np.zeros((20, 80, 3), dtype=np.uint8)
        pixels[:, :20] = [255, 0, 0]
        pixels[:, 60:] = [0, 0, 255]
        views = self.features.make_tag_views(pixels, "full")
        self.assertEqual(len(views), 1)
        view = np.asarray(views[0])
        self.assertTrue(np.any(np.all(view == [255, 0, 0], axis=-1)))
        self.assertTrue(np.any(np.all(view == [0, 0, 255], axis=-1)))
        self.assertEqual(views[0].size, (448, 448))

    def test_multiple_views_are_bounded_and_cover_the_edges(self):
        pixels = np.zeros((20, 80, 3), dtype=np.uint8)
        pixels[:, :20] = [255, 0, 0]
        pixels[:, 60:] = [0, 0, 255]
        views = self.features.make_tag_views(pixels, "multi")
        self.assertEqual(len(views), 4)
        self.assertTrue(np.all(np.asarray(views[-2]) == [255, 0, 0]))
        self.assertTrue(np.all(np.asarray(views[-1]) == [0, 0, 255]))

    def test_brief_video_subject_survives_scene_aggregation(self):
        media = self.media("video.mp4", duration=10)
        vectors = [np.array([1, 0], np.float32), np.array([-1, 0], np.float32),
                   np.array([-1, 0], np.float32), np.array([np.nan, 0], np.float32)]
        for index, vector in enumerate(vectors):
            self.session.execute(text("INSERT INTO scene_embeddings VALUES (:sid,:mid,:embedding)"),
                {"sid": index, "mid": media.id, "embedding": vector.tobytes()})
        self.session.commit()
        stored = self.features.get_tagging_vectors(media, self.session, None)
        scores = self.math.aggregate_tag_scores(np.array([[1, 0]]), stored)
        self.assertEqual(scores.tolist(), [1.0])
        self.assertLess(float(np.mean(stored, axis=0)[0]), 0)

    def test_user_cutoff_override_is_kept_for_custom_tag_descriptions(self):
        recipe = self.features.feature_recipe(self.settings.ai.clip_model.model_name,
                                               self.settings.tagging.photo_views) + ":prompts-v2"
        with patch.object(self.service, "get_clip_encoder", return_value=None), patch.object(
            self.service, "build_tag_vector_map", return_value={"dog": np.array([1, 0], np.float32)}), \
            patch.object(self.settings.tagging, "tag_descriptions", {"dog": ["a running dog"]}), \
            patch.object(self.settings.tagging, "calibrated_thresholds", {recipe: {"dog": 0.33}}):
            detector = self.service.TagDetector(["dog"], self.session)
            self.assertAlmostEqual(float(detector.thresholds[0]), 0.33)

    def test_ram_replaces_supported_tag_scores_and_reuses_cached_predictions(self):
        media = self.media("hybrid.png")
        Image.new("RGB", (40, 20), "red").save(media.path)
        encoder = SimpleNamespace(encode_images=lambda views: np.tile(np.array([1, 0], np.float32), (len(views), 1)))
        ram = SimpleNamespace(index={"dog": 0}, thresholds=np.array([0.8]), signature="test-ram",
                              predict=Mock(return_value={"dog": 0.1}))
        with patch.object(self.settings.tagging, "backend", "hybrid"), \
            patch.object(self.settings.tagging, "ram_model_path", "test.onnx"), \
            patch("app.ram_onnx.RamTagger", return_value=ram), \
            patch.object(self.service, "get_clip_encoder", return_value=encoder), \
            patch.object(self.service, "build_tag_vector_map", side_effect=lambda tags, *args: {
                tag: np.array([1, 0], np.float32) for tag in tags}):
            detector = self.service.TagDetector(["dog", "custom"], self.session)
            first = detector.predict(media, self.session)
            second = detector.predict(media, self.session)
            self.assertFalse(first["dog"].matched)
            self.assertEqual(first["dog"].source, "test-ram")
            self.assertTrue(first["custom"].matched)
            self.assertEqual(second, first)
            ram.predict.assert_called_once()
            upper = self.service.TagDetector(["Dog", "custom"], self.session)
            self.assertFalse(upper.predict(media, self.session)["Dog"].matched)
            with patch.object(self.settings.tagging, "tag_descriptions", {"dog": ["a dog running"]}):
                custom = self.service.TagDetector(["dog", "custom"], self.session)
                self.assertTrue(custom.predict(media, self.session)["dog"].matched)
                ram.predict.assert_called_once()

    def test_ram_failure_keeps_clip_predictions(self):
        with patch.object(self.settings.tagging, "backend", "hybrid"), \
            patch.object(self.settings.tagging, "ram_model_path", "missing.onnx"), \
            patch("app.ram_onnx.RamTagger", side_effect=FileNotFoundError("missing model")), \
            patch.object(self.service, "get_clip_encoder", return_value=None), \
            patch.object(self.service, "build_tag_vector_map", return_value={"dog": np.array([1, 0], np.float32)}):
            with self.assertLogs("app", level="ERROR"):
                detector = self.service.TagDetector(["dog"], self.session)
            self.assertIsNone(detector.ram)

    def test_ram_without_local_override_resolves_the_managed_model(self):
        ram = SimpleNamespace(index={"dog": 0}, thresholds=np.array([0.8]), signature="managed-ram")
        model_path = Path(self.directory.name) / "downloaded/onnx/vision_model_fp16.onnx"
        with patch.object(self.settings.tagging, "backend", "hybrid"), \
            patch.object(self.settings.tagging, "ram_model_path", None), \
            patch("app.ram_models.ensure_ram_model_files", return_value=model_path) as ensure, \
            patch("app.ram_onnx.RamTagger", return_value=ram) as load, \
            patch.object(self.service, "get_clip_encoder", return_value=None), \
            patch.object(self.service, "build_tag_vector_map", return_value={"dog": np.array([1, 0], np.float32)}):
            detector = self.service.TagDetector(["dog"], self.session)
        ensure.assert_called_once_with(self.settings.general.models_dir)
        load.assert_called_once_with(model_path, self.settings.processors.prefer_gpu)
        self.assertIs(detector.ram, ram)

    def test_ram_adapter_groups_exported_label_embeddings_and_normalizes_names(self):
        from app.ram_onnx import RamTagger
        directory = Path(self.directory.name)
        (directory / "ram_tag_list.txt").write_text("Dog\nCAT\n")
        (directory / "ram_tag_list_threshold.txt").write_text("0.8\n0.9\n")
        np.save(directory / "tag_embeddings.npy", np.arange(24, dtype=np.float32).reshape(6, 4))
        (directory / "model.onnx").write_bytes(b"test")
        session = Mock()
        session.get_inputs.return_value = [SimpleNamespace(name="label_embed", shape=[None, 4])]
        session.run.return_value = [np.array([[0.95]], np.float32)]
        with patch("app.ram_onnx.create_onnx_session", return_value=session):
            ram = RamTagger(directory / "model.onnx")
            result = ram.predict(Image.new("RGB", (40, 20), "red"), ["dog"])
            self.assertAlmostEqual(result["dog"], 0.95)
            values = session.run.call_args.args[1]
            self.assertEqual(values["label_embed"].shape, (3, 4))
            self.assertEqual(values["pixel_values"].shape, (1, 3, 384, 384))
            session.run.return_value = [np.array([[np.nan]], np.float32)]
            with self.assertRaisesRegex(ValueError, "non-finite"):
                ram.predict(Image.new("RGB", (40, 20)), ["dog"])

    def test_invalid_user_calibrations_are_rejected(self):
        from app.config.schema import TaggingSettings
        for value in (np.nan, np.inf, 2.0):
            with self.subTest(value=value), self.assertRaises(ValueError):
                TaggingSettings(calibrated_thresholds={"model": {"dog": value}})

    def test_background_composition_cannot_change_fallback_cutoffs(self):
        matrix = np.eye(2)
        left = self.math.calibrate_tag_thresholds(matrix, np.array([[0.1, 0.9], [0.1, 0.8]]))
        right = self.math.calibrate_tag_thresholds(matrix, np.array([[0.9, 0.1], [0.8, 0.1]]))
        np.testing.assert_array_equal(left, right)

    def test_labeled_threshold_uses_positive_and_negative_examples(self):
        scores = np.array([0.19, 0.20, 0.21, 0.22, 0.08, 0.09, 0.10, 0.11])
        labels = np.array([True] * 4 + [False] * 4)
        threshold = self.math.fit_tag_threshold(scores, labels, default=0.25)
        self.assertGreater(threshold, 0.11)
        self.assertLess(threshold, 0.19)
        self.assertEqual(self.math.fit_tag_threshold(scores[:4], labels[:4]), self.math.SIMILARITY_THRESHOLD)

    def test_unreliable_or_nonfinite_examples_do_not_force_a_cutoff(self):
        scores = np.array([0.2] * 8 + [np.nan, np.inf])
        labels = np.array([True] * 4 + [False] * 4 + [True, False])
        self.assertEqual(self.math.fit_tag_threshold(scores, labels, default=0.27), 0.27)

    def test_synonyms_and_custom_descriptions_are_separate_prompts(self):
        seen = []
        def encode(prompts):
            seen.extend(prompts)
            return np.tile(np.array([1, 0], np.float32), (len(prompts), 1))
        with patch.object(self.math, "get_clip_encoder", return_value=SimpleNamespace(encode_texts=encode)):
            vectors = self.math.build_tag_vector_map(["restaurant / cafe / bar", "holiday"],
                {"holiday": ["a family on vacation"]})
        self.assertFalse(any(" / " in prompt for prompt in seen))
        self.assertIn("a photo of a cafe", seen)
        self.assertIn("a photo of a family on vacation", seen)
        np.testing.assert_array_equal(vectors["holiday"], [1, 0])
        self.assertEqual(self.math.tag_descriptions("dog", {"dog": [" "]}), ("a dog", "dogs"))

    def test_rejection_survives_retagging_and_manual_add_undoes_it(self):
        media = self.media()
        self.service.apply_tag_predictions(self.session, media, {"dog": self.prediction()})
        self.session.commit()
        tag = self.session.exec(select(self.Tag).where(self.Tag.name == "dog")).one()
        self.api.remove_tag_from_media(media.id, tag.id, self.session)
        self.service.apply_tag_predictions(self.session, media, {"dog": self.prediction(0.999)})
        self.session.commit()
        self.assertIsNone(self.session.get(self.Link, (media.id, tag.id)))
        self.assertFalse(self.session.get(self.Feedback, (media.id, tag.id)).accepted)
        self.api.attach_tag_to_media(media.id, tag.id, self.session)
        self.assertTrue(self.session.get(self.Feedback, (media.id, tag.id)).accepted)
        self.assertIsNone(self.session.get(self.Link, (media.id, tag.id)).auto_score)

    def test_manual_acceptance_promotes_an_existing_automatic_tag(self):
        media = self.media()
        self.service.apply_tag_predictions(self.session, media, {"dog": self.prediction()})
        self.session.commit()
        tag = self.session.exec(select(self.Tag).where(self.Tag.name == "dog")).one()
        self.api.attach_tag_to_media(media.id, tag.id, self.session)
        link = self.session.get(self.Link, (media.id, tag.id))
        self.assertIsNone(link.auto_score)
        self.assertIsNone(link.auto_source)

    def test_retagging_prunes_failed_auto_matches_but_preserves_manual_tags(self):
        media = self.media()
        self.service.apply_tag_predictions(self.session, media, {"dog": self.prediction(), "cat": self.prediction()})
        self.session.commit()
        cat = self.session.exec(select(self.Tag).where(self.Tag.name == "cat")).one()
        self.api.attach_tag_to_media(media.id, cat.id, self.session)
        self.service.apply_tag_predictions(self.session, media,
            {"dog": self.prediction(0.1), "cat": self.prediction(0.1)})
        self.session.commit()
        self.session.expire(media, ["tags"])
        self.assertEqual([tag.name for tag in media.tags], ["cat"])

    def test_tag_features_cache_and_source_change_leave_search_vectors_untouched(self):
        media = self.media("cache.png")
        Image.new("RGB", (40, 20), "red").save(media.path)
        search_blob = np.array([0, 1], np.float32).tobytes()
        self.session.execute(text("INSERT INTO media_embeddings VALUES (:id,:embedding)"),
            {"id": media.id, "embedding": search_blob})
        calls = []
        def encode(views):
            calls.append(len(views))
            return np.tile(np.array([1, 0], np.float32), (len(views), 1))
        encoder = SimpleNamespace(encode_images=encode)
        self.features.get_tagging_vectors(media, self.session, encoder)
        self.features.get_tagging_vectors(media, self.session, encoder)
        self.assertEqual(len(calls), 1)
        stamp = Path(media.path).stat()
        Image.new("RGB", (40, 20), "blue").save(media.path)
        os.utime(media.path, ns=(stamp.st_atime_ns, stamp.st_mtime_ns + 1000000))
        self.features.get_tagging_vectors(media, self.session, encoder)
        self.assertEqual(len(calls), 2)
        stored = self.session.execute(text("SELECT embedding FROM media_embeddings WHERE media_id=:id"),
            {"id": media.id}).scalar_one()
        self.assertEqual(stored, search_blob)

    def test_feedback_calibrates_only_the_matching_model_and_view_recipe(self):
        tag = self.Tag(name="dog")
        self.session.add(tag)
        self.session.commit()
        recipe = self.features.feature_recipe(self.settings.ai.clip_model.model_name,
                                               self.settings.tagging.photo_views)
        for index, score in enumerate([0.19, 0.2, 0.21, 0.22, 0.08, 0.09, 0.1, 0.11]):
            media = self.media(f"feedback-{index}.jpg")
            self.service.record_tag_feedback(self.session, media.id, tag.id, index < 4)
            self.session.add(self.Feature(media_id=media.id, recipe=recipe,
                source_mtime_ns=0, source_size=1, dimension=2,
                vectors=np.array([score, np.sqrt(1 - score * score)], np.float32).tobytes()))
        self.session.commit()
        with patch.object(self.service, "get_clip_encoder", return_value=None), patch.object(
            self.service, "build_tag_vector_map", return_value={"dog": np.array([1, 0], np.float32)}), patch.object(self.service, "CLIP_THRESHOLDS", {}):
            detector = self.service.TagDetector(["dog"], self.session)
            self.assertLess(detector.thresholds[0], 0.19)
            with patch.object(self.settings.tagging, "calibrated_thresholds", {detector.signature: {"dog": 0.33}}):
                overridden = self.service.TagDetector(["dog"], self.session)
                self.assertAlmostEqual(float(overridden.thresholds[0]), 0.33)
            with patch.object(self.settings.tagging, "photo_views", "center" if self.settings.tagging.photo_views != "center" else "full"):
                changed = self.service.TagDetector(["dog"], self.session)
                self.assertAlmostEqual(float(changed.thresholds[0]), self.settings.tagging.similarity_threshold)

    def test_migration_keeps_existing_links(self):
        from alembic.migration import MigrationContext
        from alembic.operations import Operations
        migration_path = Path(__file__).resolve().parents[1] / "alembic/versions/f0a1b2c3d4e5_add_tagging_feedback.py"
        spec = importlib.util.spec_from_file_location("tagging_migration", migration_path)
        migration = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(migration)
        engine = create_engine("sqlite://")
        self.addCleanup(engine.dispose)
        with engine.begin() as connection:
            connection.execute(text("CREATE TABLE media(id INTEGER PRIMARY KEY)"))
            connection.execute(text("CREATE TABLE tag(id INTEGER PRIMARY KEY)"))
            connection.execute(text("CREATE TABLE mediataglink(media_id INTEGER,tag_id INTEGER,auto_score FLOAT)"))
            connection.execute(text("INSERT INTO mediataglink VALUES (1,2,0.3)"))
            connection.execute(text("INSERT INTO mediataglink VALUES (1,3,NULL)"))
            with patch.object(migration, "op", Operations(MigrationContext.configure(connection))):
                migration.upgrade()
            self.assertIn("auto_source", {column["name"] for column in inspect(connection).get_columns("mediataglink")})
            self.assertEqual(connection.execute(text("SELECT COUNT(*) FROM mediataglink")).scalar_one(), 2)
            self.assertIn("mediatagfeedback", inspect(connection).get_table_names())
            self.assertEqual(connection.execute(text("SELECT tag_id,accepted FROM mediatagfeedback")).all(), [(3, 1)])


if __name__ == "__main__":
    unittest.main()
