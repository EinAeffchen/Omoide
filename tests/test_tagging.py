"""Tagging regressions; run with python -m unittest discover -s tests."""
import os
import tempfile
import unittest
from datetime import datetime, timedelta
from unittest.mock import patch
from types import SimpleNamespace

import numpy as np
from sqlalchemy import text
from sqlmodel import Session, SQLModel, create_engine, select


class TaggingTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.profile = tempfile.TemporaryDirectory()
        cls.addClassCleanup(cls.profile.cleanup)
        env = patch.dict(os.environ, {
            "APPDATA": cls.profile.name,
            "XDG_CONFIG_HOME": cls.profile.name,
        })
        env.start()
        cls.addClassCleanup(env.stop)

        from app import tagging
        from app.api.tasks import list_completed_tasks
        from app.models import Media, MediaTagLink, ProcessingTask, Tag
        from app.processors.auto_tagger import AutoTagger
        from app.tasks import auto_tagging
        from app import tagging_service

        cls.tagging = tagging
        cls.auto_tagging = auto_tagging
        cls.tagging_service = tagging_service
        cls.AutoTagger = AutoTagger
        cls.Media = Media
        cls.MediaTagLink = MediaTagLink
        cls.ProcessingTask = ProcessingTask
        cls.Tag = Tag
        cls.list_completed_tasks = staticmethod(list_completed_tasks)

    def setUp(self):
        self.engine = create_engine("sqlite://")
        SQLModel.metadata.create_all(self.engine)
        self.addCleanup(self.engine.dispose)
        with self.engine.begin() as connection:
            connection.execute(text(
                "CREATE TABLE media_embeddings (media_id INTEGER PRIMARY KEY, embedding BLOB)"
            ))
        db_patch = patch.object(self.auto_tagging.db, "engine", self.engine)
        db_patch.start()
        self.addCleanup(db_patch.stop)
        encoder_patch = patch.object(self.tagging_service, "get_clip_encoder", return_value=SimpleNamespace())
        encoder_patch.start()
        self.addCleanup(encoder_patch.stop)
        vector_patch = patch.object(self.tagging_service, "build_tag_vector_map",
            side_effect=lambda tags, *args: {tag: np.array([1, 0], dtype=np.float32) for tag in tags})
        vector_patch.start()
        self.addCleanup(vector_patch.stop)

    def test_common_subject_does_not_have_to_be_a_library_outlier(self):
        # Unit embeddings for a library rich in the same subject. Previously,
        # mean + 2 sigma excluded even a clear 0.35 match in this distribution.
        scores = np.array([0.28, 0.31, 0.34, 0.37, 0.40], dtype=np.float32)
        sample = np.column_stack((scores, np.sqrt(1 - scores ** 2)))
        thresholds = self.tagging.calibrate_tag_thresholds(
            np.array([[1, 0]], dtype=np.float32), sample
        )
        self.assertLess(float(thresholds[0]), 0.35)
        self.assertGreater(float(thresholds[0]), 0.20)

    def test_calibration_keeps_unrelated_low_scores_below_cutoff(self):
        sample = np.array([[0.02, 0.08], [0.04, 0.09], [0.03, 0.10]])
        thresholds = self.tagging.calibrate_tag_thresholds(np.eye(2), sample)
        self.assertTrue(np.all(thresholds > sample.max(axis=0)))

    def test_empty_and_single_item_libraries_use_fallback(self):
        for sample in (np.empty((0, 2)), np.array([[0.35, 0.2]])):
            with self.subTest(sample=sample):
                thresholds = self.tagging.calibrate_tag_thresholds(np.eye(2), sample)
                np.testing.assert_allclose(thresholds, self.tagging.SIMILARITY_THRESHOLD)

    def test_basic_people_tags_are_in_default_vocabulary(self):
        self.assertTrue({"person", "man", "woman"}.issubset(self.AutoTagger.default_tags))

    def test_custom_tagging_reuses_existing_tags_and_is_idempotent(self):
        with Session(self.engine) as session:
            tag = self.Tag(name="man")
            media = self.Media(path="portrait.jpg", filename="portrait.jpg", size=10,
                               embeddings_created=True)
            task = self.ProcessingTask(task_type="auto_tag_custom")
            session.add_all([tag, media, task])
            session.commit()
            media_id, task_id = media.id, task.id
            session.execute(text(
                "INSERT INTO media_embeddings VALUES (:id, :embedding)"
            ), {"id": media_id, "embedding": np.array([0.35, 0.94], dtype=np.float32).tobytes()})
            second = self.Media(path="another-portrait.jpg", filename="another-portrait.jpg",
                                size=10, embeddings_created=True)
            session.add(second)
            session.flush()
            session.execute(text("INSERT INTO media_embeddings VALUES (:id, :embedding)"),
                            {"id": second.id, "embedding": np.array([0.4, 0.92], dtype=np.float32).tobytes()})
            session.commit()

        vectors = {"man": np.array([1, 0], dtype=np.float32)}
        with patch.object(self.tagging_service, "build_tag_vector_map", return_value=vectors):
            self.auto_tagging.run_custom_auto_tagging(task_id, ["man"])
            self.auto_tagging.run_custom_auto_tagging(task_id, ["man"])

        with Session(self.engine) as session:
            links = session.exec(select(self.MediaTagLink)).all()
            self.assertEqual(len(links), 2)
            link = next(link for link in links if link.media_id == media_id)
            self.assertAlmostEqual(link.auto_score, 0.35, places=5)
            self.assertEqual(len(session.exec(select(self.Tag)).all()), 1)
            self.assertEqual(session.get(self.ProcessingTask, task_id).status, "completed")

    def test_new_photo_processor_and_custom_job_use_the_same_cutoff(self):
        from app import xmp
        with Session(self.engine) as session:
            media = self.Media(path="new.jpg", filename="new.jpg", size=10,
                               embeddings_created=True, ran_auto_tagging=False)
            session.add(media)
            session.commit()
            session.execute(text("INSERT INTO media_embeddings VALUES (:id, :embedding)"),
                            {"id": media.id, "embedding": np.array([0.35, 0.94], dtype=np.float32).tobytes()})
            session.commit()
            processor = self.AutoTagger()
            processor._detector = self.tagging_service.TagDetector(["man"], session)
            with patch.object(xmp, "sync_sidecar"):
                self.assertTrue(processor.process(media, session, []))
            session.refresh(media)
            self.assertTrue(media.ran_auto_tagging)
            self.assertEqual([tag.name for tag in media.tags], ["man"])

    def test_custom_tag_schedule_keeps_new_tags_while_another_job_runs(self):
        with Session(self.engine) as session:
            task = self.ProcessingTask(task_type="auto_tag_custom", status="running")
            session.add(task)
            session.commit()
            task_id = task.id
            session.execute(text("INSERT INTO media_embeddings VALUES (1, :embedding)"),
                            {"embedding": np.array([1, 0], dtype=np.float32).tobytes()})
            session.add(self.Media(id=1, path="portrait.jpg", filename="portrait.jpg",
                                   size=10, embeddings_created=True))
            session.commit()
        with patch.object(self.auto_tagging.threading, "Thread") as thread:
            task = self.auto_tagging.schedule_custom_auto_tagging(["woman"])
            thread.return_value.start.assert_called_once()
            self.assertEqual(thread.call_args.kwargs["args"], (task.id, ("woman",)))
        self.assertIsInstance(task, self.ProcessingTask)
        self.assertNotEqual(task.id, task_id)
        with Session(self.engine) as session:
            self.assertEqual(session.get(self.ProcessingTask, task.id).status, "pending")

    def test_custom_tag_model_failure_does_not_leave_task_running(self):
        with Session(self.engine) as session:
            task = self.ProcessingTask(task_type="auto_tag_custom")
            session.add(task)
            media = self.Media(path="model-failure.jpg", filename="model-failure.jpg", size=1,
                               embeddings_created=True)
            session.add(media)
            session.commit()
            session.execute(text("INSERT INTO media_embeddings VALUES (:id, :embedding)"),
                {"id": media.id, "embedding": np.array([1, 0], dtype=np.float32).tobytes()})
            session.commit()
            task_id = task.id
        with self.assertLogs("app", level="ERROR"):
            with patch.object(self.tagging_service, "build_tag_vector_map", side_effect=RuntimeError("model failed")):
                self.auto_tagging._run_queued_custom_auto_tagging(task_id, ["woman"])
        with Session(self.engine) as session:
            self.assertEqual(session.get(self.ProcessingTask, task_id).status, "failed")

    def test_cancelled_queued_batch_is_not_started(self):
        with Session(self.engine) as session:
            task = self.ProcessingTask(task_type="auto_tag_custom", status="cancelled")
            session.add(task)
            session.commit()
            task_id = task.id
        with patch.object(self.auto_tagging, "run_custom_auto_tagging") as run:
            self.auto_tagging._run_queued_custom_auto_tagging(task_id, ["woman"])
            run.assert_not_called()

    def test_completed_snapshot_catches_jobs_that_never_appeared_active(self):
        now = datetime(2026, 1, 1)
        with Session(self.engine) as session:
            old = self.ProcessingTask(task_type="auto_tag_custom", status="completed",
                                      finished_at=now)
            fast = self.ProcessingTask(task_type="auto_tag_custom", status="completed",
                                       finished_at=now + timedelta(seconds=1))
            scan = self.ProcessingTask(task_type="scan", status="completed", finished_at=now)
            running = self.ProcessingTask(task_type="process_media", status="running")
            failed = self.ProcessingTask(task_type="scan", status="failed",
                                         finished_at=now + timedelta(seconds=2))
            session.add_all([old, fast, scan, running, failed])
            session.commit()
            completed = self.list_completed_tasks(session)
            self.assertEqual({task.id for task in completed}, {fast.id, scan.id})


if __name__ == "__main__":
    unittest.main()
