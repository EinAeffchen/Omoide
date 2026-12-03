"""Image coverage for tagging without changing the search embedding format."""
from __future__ import annotations

from pathlib import Path
import numpy as np
from PIL import Image, ImageOps
from sqlalchemy import text
from sqlmodel import Session

from app.config import settings
from app.models import Media, TaggingFeature
from app.vectors import vector_from_stored

VIEW_VERSION = "views-v1"


def make_tag_views(image: Image.Image | np.ndarray, mode: str = "multi") -> list[Image.Image]:
    """Full composition plus center/edge crops; bounded to four image passes."""
    image = Image.fromarray(image) if isinstance(image, np.ndarray) else image
    image = image.convert("RGB")
    if mode == "center":
        return [image]
    width, height = image.size
    # Pad before the encoder's center crop so the full composition survives it.
    color = tuple(int(channel) for channel in np.asarray(image.resize((1, 1)))[0, 0])
    full = ImageOps.pad(image, (448, 448), method=Image.Resampling.BICUBIC, color=color)
    if mode == "full" or max(width, height) / min(width, height) < 1.05:
        return [full]
    views = [full, image]
    if max(width, height) / min(width, height) >= 1.25:
        edge = min(width, height)
        boxes = ((0, 0, edge, edge), (width - edge, height - edge, width, height))
        views.extend(image.crop(box) for box in boxes)
    return views


def feature_recipe(model_name: str, mode: str) -> str:
    return f"{model_name}:{VIEW_VERSION}:{mode}"


def stored_vectors(media_id: int, session: Session, video: bool = False) -> np.ndarray | None:
    if video:
        rows = session.exec(text(
            "SELECT embedding FROM scene_embeddings WHERE media_id=:id ORDER BY scene_id"
        ).bindparams(id=media_id)).all()
        vectors = [vector_from_stored(row[0]) for row in rows]
        valid = [vector for vector in vectors if vector is not None and vector.size
                 and np.isfinite(vector).all()]
        if valid:
            return np.stack(valid).astype(np.float32)
    row = session.exec(text(
        "SELECT embedding FROM media_embeddings WHERE media_id=:id"
    ).bindparams(id=media_id)).first()
    vector = vector_from_stored(row[0]) if row else None
    return vector[None, :] if vector is not None and vector.size and np.isfinite(vector).all() else None


def get_tagging_vectors(media: Media, session: Session, encoder, scenes=None) -> np.ndarray | None:
    if media.duration is not None:
        # Scene embeddings already exist; no need to re-decode the video.
        return stored_vectors(media.id, session, video=True)
    path = Path(media.path)
    try:
        stamp = path.stat()
    except OSError:
        return stored_vectors(media.id, session)
    recipe = feature_recipe(settings.ai.clip_model.model_name, settings.tagging.photo_views)
    cached = session.get(TaggingFeature, media.id)
    if (cached is not None and cached.recipe == recipe
        and cached.source_mtime_ns == stamp.st_mtime_ns
        and cached.source_size == stamp.st_size):
        return np.frombuffer(cached.vectors, dtype=np.float32).reshape(-1, cached.dimension)

    # Center mode is the exact search view, so reuse an existing embedding
    # when the file has not changed since it was indexed. Other modes keep
    # their own features and never replace the search vector.
    vectors = None
    if (settings.tagging.photo_views == "center" and cached is None
        and media.inserted_at is not None
        and stamp.st_mtime <= media.inserted_at.timestamp() + 1):
        stored = stored_vectors(media.id, session)
        if stored is not None and stored.shape[1] == settings.ai.clip_model.embedding_size:
            vectors = stored
    from app.frames import PhotoScene, load_photo_scene
    photo = next((scene for scene in (scenes or []) if isinstance(scene, PhotoScene)), None)
    owned = photo is None
    if photo is None and vectors is None:
        photo = load_photo_scene(path)
    if vectors is None:
        views = make_tag_views(photo.rgb, settings.tagging.photo_views)
        try:
            vectors = encoder.encode_images(views).astype(np.float32)
        finally:
            for view in views:
                view.close()
            if owned:
                photo.image.close()
    if cached is None:
        cached = TaggingFeature(media_id=media.id, recipe=recipe,
            source_mtime_ns=stamp.st_mtime_ns, source_size=stamp.st_size,
            dimension=vectors.shape[1], vectors=vectors.tobytes())
    else:
        changed_file = cached.source_mtime_ns != stamp.st_mtime_ns or cached.source_size != stamp.st_size
        cached.recipe = recipe
        cached.source_mtime_ns = stamp.st_mtime_ns
        cached.source_size = stamp.st_size
        cached.dimension = vectors.shape[1]
        cached.vectors = vectors.tobytes()
        if changed_file:
            cached.ram_model, cached.ram_scores = None, None
    session.add(cached)
    session.flush()
    return vectors
