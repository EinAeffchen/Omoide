"""Shared predictions, supervised calibration, and correction-aware tag writes."""
from __future__ import annotations

from dataclasses import dataclass
from datetime import datetime
from pathlib import Path
import re

import numpy as np
from sqlmodel import Session, select

from app.clip_onnx import get_clip_encoder
from app.config import settings
from app.logger import logger
from app.models import Media, MediaTagFeedback, MediaTagLink, Tag, TaggingFeature
from app.tagging import aggregate_tag_scores, build_tag_vector_map, fit_tag_threshold, tag_descriptions
from app.tagging_features import feature_recipe, get_tagging_vectors
from app.tagging_presets import CLIP_THRESHOLDS, RAM_THRESHOLDS


@dataclass(frozen=True)
class TagPrediction:
    score: float
    threshold: float
    source: str

    @property
    def matched(self) -> bool:
        return bool(np.isfinite(self.score) and self.score > self.threshold)


def record_tag_feedback(session: Session, media_id: int, tag_id: int, accepted: bool) -> None:
    feedback = session.get(MediaTagFeedback, (media_id, tag_id))
    if feedback is None:
        feedback = MediaTagFeedback(media_id=media_id, tag_id=tag_id, accepted=accepted)
    feedback.accepted = accepted
    feedback.updated_at = datetime.now()
    session.add(feedback)


class TagDetector:
    def __init__(self, tags: list[str], session: Session):
        self.encoder = get_clip_encoder()
        self.names = tags
        self._names_by_key = {tag.lower(): tag for tag in tags}
        vectors = build_tag_vector_map(tags, settings.tagging.tag_descriptions)
        self.matrix = np.stack([vectors[tag] for tag in tags]) if tags else np.empty((0, 0))
        self.recipe = feature_recipe(settings.ai.clip_model.model_name, settings.tagging.photo_views)
        self.signature = f"{self.recipe}:prompts-v2"
        self.thresholds = np.full(len(tags), settings.tagging.similarity_threshold, dtype=np.float32)
        presets = CLIP_THRESHOLDS.get(self.signature, {})
        overrides = settings.tagging.calibrated_thresholds.get(self.signature, {})
        custom_descriptions = {name.lower() for name in settings.tagging.tag_descriptions}
        for index, name in enumerate(tags):
            if name.lower() in presets and name.lower() not in custom_descriptions:
                self.thresholds[index] = presets[name.lower()]
            if name.lower() in overrides:
                self.thresholds[index] = overrides[name.lower()]
        if settings.tagging.learn_from_feedback:
            self._learn_thresholds(session)
        self.ram = None
        self.ram_thresholds: dict[str, float] = {}
        self.ram_labels: dict[str, list[str]] = {}
        if settings.tagging.backend == "hybrid":
            try:
                from app.ram_onnx import RamTagger
                from app.ram_models import resolve_ram_model_path
                model_path = resolve_ram_model_path(settings.tagging.ram_model_path, settings.general.models_dir)
                self.ram = RamTagger(model_path, settings.processors.prefer_gpu)
                for tag in tags:
                    if tag.lower() in custom_descriptions:
                        self.ram_labels[tag.lower()] = []
                        continue
                    aliases = [tag, *tag_descriptions(tag, settings.tagging.tag_descriptions)]
                    aliases.extend(part.strip() for part in tag.split(" / "))
                    labels = {re.sub(r"^(a|an) ", "", alias.lower()) for alias in aliases}
                    self.ram_labels[tag.lower()] = sorted(labels & self.ram.index.keys())
                self.ram_thresholds = {**RAM_THRESHOLDS.get(self.ram.signature, {}),
                    **settings.tagging.calibrated_thresholds.get(self.ram.signature, {})}
                if settings.tagging.learn_from_feedback:
                    self._learn_ram_thresholds(session)
            except Exception:
                self.ram = None
                logger.exception("RAM++ could not be loaded; using CLIP tagging")

    def _learn_ram_thresholds(self, session: Session) -> None:
        rows = session.exec(select(Tag.name, MediaTagFeedback.accepted, TaggingFeature.ram_scores)
            .join(MediaTagFeedback, MediaTagFeedback.tag_id == Tag.id)
            .join(TaggingFeature, TaggingFeature.media_id == MediaTagFeedback.media_id)
            .where(TaggingFeature.ram_model == self.ram.signature)
            .order_by(MediaTagFeedback.updated_at.desc()).limit(4000)).all()
        examples: dict[str, list[tuple[float, bool]]] = {}
        for name, accepted, scores in rows:
            aliases = self.ram_labels.get(name, [])
            available = [(scores[label], float(self.ram.thresholds[self.ram.index[label]]))
                         for label in aliases if scores and label in scores]
            if available:
                score, _ = max(available, key=lambda pair: pair[0] - pair[1])
                examples.setdefault(name, []).append((score, accepted))
        for name, values in examples.items():
            if name in settings.tagging.calibrated_thresholds.get(self.ram.signature, {}):
                continue
            if sum(accepted for _, accepted in values) < 4 or sum(not accepted for _, accepted in values) < 4:
                continue
            default = self.ram_thresholds.get(name,
                float(self.ram.thresholds[self.ram.index[self.ram_labels[name][0]]]))
            self.ram_thresholds[name] = fit_tag_threshold(np.array([score for score, _ in values]),
                np.array([accepted for _, accepted in values]), default=default,
                target_precision=settings.tagging.target_precision)

    def _learn_thresholds(self, session: Session) -> None:
        # Only features from this exact model/view recipe are comparable.
        rows = session.exec(select(Tag.name, MediaTagFeedback.accepted,
            TaggingFeature.vectors, TaggingFeature.dimension)
            .join(MediaTagFeedback, MediaTagFeedback.tag_id == Tag.id)
            .join(TaggingFeature, TaggingFeature.media_id == MediaTagFeedback.media_id)
            .where(TaggingFeature.recipe == self.recipe)
            .order_by(MediaTagFeedback.updated_at.desc()).limit(4000)).all()
        samples: dict[str, list[tuple[np.ndarray, bool]]] = {}
        for name, accepted, blob, dimension in rows:
            vectors = np.frombuffer(blob, dtype=np.float32).reshape(-1, dimension)
            samples.setdefault(name, []).append((vectors, accepted))
        for index, name in enumerate(self.names):
            if name.lower() in settings.tagging.calibrated_thresholds.get(self.signature, {}):
                continue
            examples = samples.get(name.lower(), [])
            if not examples:
                continue
            scores = np.array([aggregate_tag_scores(self.matrix[index:index + 1], vectors)[0]
                               for vectors, _ in examples])
            labels = np.array([accepted for _, accepted in examples])
            self.thresholds[index] = fit_tag_threshold(scores, labels,
                default=float(self.thresholds[index]), target_precision=settings.tagging.target_precision)

    def predict(self, media: Media, session: Session, scenes=None) -> dict[str, TagPrediction]:
        vectors = get_tagging_vectors(media, session, self.encoder, scenes)
        if vectors is None or not self.names:
            return {}
        scores = aggregate_tag_scores(self.matrix, vectors)
        result = {name: TagPrediction(float(score), float(threshold), self.signature)
                  for name, score, threshold in zip(self.names, scores, self.thresholds)}
        if self.ram is not None and media.duration is None:
            try:
                self._apply_ram(media, session, result, scenes)
            except Exception:
                logger.exception("RAM++ failed for media %s; using CLIP predictions", media.id)
        return result

    def _apply_ram(self, media: Media, session: Session, result, scenes) -> None:
        labels = sorted({label for aliases in self.ram_labels.values() for label in aliases})
        if not labels:
            return
        cache = session.get(TaggingFeature, media.id)
        cached = (cache.ram_scores or {}) if cache and cache.ram_model == self.ram.signature else {}
        if not set(labels).issubset(cached):
            from app.frames import PhotoScene, load_photo_scene
            photo = next((scene for scene in (scenes or []) if isinstance(scene, PhotoScene)), None)
            owned = photo is None
            photo = photo or load_photo_scene(Path(media.path))
            try:
                cached = {**cached, **self.ram.predict(photo.rgb, labels)}
            finally:
                if owned:
                    photo.image.close()
            if cache is not None:
                cache.ram_model, cache.ram_scores = self.ram.signature, cached
                session.add(cache)
        for name, aliases in self.ram_labels.items():
            candidates = [(cached[label], float(self.ram.thresholds[self.ram.index[label]]))
                          for label in aliases if label in cached]
            if candidates:
                score, threshold = max(candidates, key=lambda pair: pair[0] - pair[1])
                threshold = self.ram_thresholds.get(name.lower(), threshold)
                result[self._names_by_key[name]] = TagPrediction(score, threshold, self.ram.signature)


def apply_tag_predictions(session: Session, media: Media, predictions: dict[str, TagPrediction]) -> bool:
    """Reconcile evaluated auto tags while preserving manual tags and rejections."""
    rejected = set(session.exec(select(Tag.name).join(MediaTagFeedback,
        MediaTagFeedback.tag_id == Tag.id).where(
            MediaTagFeedback.media_id == media.id, MediaTagFeedback.accepted.is_(False))).all())
    links = dict(session.exec(select(Tag.name, MediaTagLink).join(MediaTagLink,
        MediaTagLink.tag_id == Tag.id).where(MediaTagLink.media_id == media.id)).all())
    changed = False
    for name, prediction in predictions.items():
        name = name.lower()
        existing = links.get(name)
        if existing is not None and existing.auto_score is None:
            continue
        if name in rejected or not prediction.matched:
            if existing is not None:
                session.delete(existing)
                changed = True
            continue
        if existing is None:
            tag_id = session.exec(select(Tag.id).where(Tag.name == name)).first()
            if tag_id is None:
                tag = Tag(name=name)
                session.add(tag)
                session.flush()
                tag_id = tag.id
            existing = MediaTagLink(media_id=media.id, tag_id=tag_id)
        elif existing.auto_score == prediction.score and existing.auto_source == prediction.source:
            continue
        existing.auto_score = prediction.score
        existing.auto_source = prediction.source
        session.add(existing)
        changed = True
    if changed:
        session.flush()
        session.expire(media, ["tags"])
        from app.xmp import sync_sidecar
        sync_sidecar(session, media)
    return changed
