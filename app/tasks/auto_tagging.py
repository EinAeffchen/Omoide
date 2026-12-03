"""Apply new custom tags using the same detector as normal imports."""
from __future__ import annotations

import threading
from collections.abc import Sequence
from datetime import UTC, datetime
from functools import partial

from sqlalchemy import text
from sqlmodel import Session, select

import app.database as db
from app.concurrency import heavy_writer
from app.database import safe_commit
from app.models import Media, ProcessingTask
from app.tagging import sanitize_custom_tag_list
from app.tagging_service import TagDetector, apply_tag_predictions
from app.tasks.common import _run_task_guarded
from app.tasks.state import clear_task_progress, record_task_failure, set_task_progress

COUNT_CUSTOM_AUTOTAG_MEDIA_SQL = text("""
    SELECT COUNT(*) FROM media m
    WHERE m.missing_since IS NULL AND m.embeddings_created=1
""")


def _is_cancelled(task_id: str) -> bool:
    with Session(db.engine) as session:
        task = session.get(ProcessingTask, task_id)
        return task is None or task.status == "cancelled"


def run_custom_auto_tagging(task_id: str, tags: Sequence[str]) -> None:
    tags = sanitize_custom_tag_list(tags)
    with Session(db.engine) as session:
        task = session.get(ProcessingTask, task_id)
        if task is None or task.status == "cancelled":
            return
        task.status = "running"
        task.started_at = datetime.now(UTC)
        task.processed = 0
        task.total = session.exec(COUNT_CUSTOM_AUTOTAG_MEDIA_SQL).scalar_one()
        session.add(task)
        safe_commit(session)
        set_task_progress(task_id, current_step="preparing", tags=len(tags))
        detector = TagDetector(tags, session) if tags and task.total else None
        after = 0
        cancelled = False
        while detector is not None:
            batch = session.exec(select(Media).where(
                Media.id > after, Media.missing_since.is_(None),
                Media.embeddings_created.is_(True),
            ).order_by(Media.id).limit(100)).all()
            if not batch:
                break
            for media in batch:
                if _is_cancelled(task_id):
                    cancelled = True
                    break
                after = media.id
                set_task_progress(task_id, current_step="tagging", current_item=media.path)
                try:
                    with session.begin_nested():
                        predictions = detector.predict(media, session)
                        if not predictions:
                            raise ValueError("No usable tag features for this media")
                        apply_tag_predictions(session, media, predictions)
                except Exception as error:
                    record_task_failure(task_id, path=media.path, reason=str(error))
                task.processed += 1
                session.add(task)
                # Commit each image so UI corrections and cancellation stay fresh.
                safe_commit(session)
            if cancelled:
                break
        session.refresh(task)
        if not cancelled and task.status != "cancelled":
            task.status = "completed"
        task.finished_at = datetime.now(UTC)
        session.add(task)
        safe_commit(session)
        clear_task_progress(task_id)


def _run_queued_custom_auto_tagging(task_id: str, tags: Sequence[str]) -> None:
    with heavy_writer(name="auto_tag_custom", cancelled=lambda: _is_cancelled(task_id)) as acquired:
        if acquired and not _is_cancelled(task_id):
            _run_task_guarded(partial(run_custom_auto_tagging, tags=tags), task_id)


def schedule_custom_auto_tagging(tags: Sequence[str]) -> ProcessingTask | None:
    tags = sanitize_custom_tag_list(tags)
    if not tags:
        return None
    with Session(db.engine) as session:
        total = session.exec(COUNT_CUSTOM_AUTOTAG_MEDIA_SQL).scalar_one()
        if not total:
            return None
        task = ProcessingTask(task_type="auto_tag_custom")
        session.add(task)
        safe_commit(session)
        session.refresh(task)
        task_id = task.id
    threading.Thread(target=_run_queued_custom_auto_tagging,
        args=(task_id, tuple(tags)), name=f"auto-tag-custom-{task_id}", daemon=True).start()
    return task
