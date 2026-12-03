from __future__ import annotations

from collections.abc import Iterable, Sequence
import re

import numpy as np

from app.clip_onnx import get_clip_encoder

# Fallback for tags without a measured preset or enough explicit feedback.
SIMILARITY_THRESHOLD: float = 0.20

# Legacy prompts retained for reproducible comparisons in the evaluation tools.
PROMPT_TEMPLATES: tuple[str, ...] = (
    "{tag}",
    "a photo of {tag}",
    "a photo of a {tag}",
    "a picture of {tag}",
)

# Descriptions describe visual evidence; the stored tag name stays unchanged.
# Slash-separated labels are expanded into individual concepts before encoding.
TAG_DESCRIPTIONS: dict[str, tuple[str, ...]] = {
    "person": ("a person", "people"),
    "man": ("a man", "men"),
    "woman": ("a woman", "women"),
    "kids / children": ("a child", "children"),
    "baby": ("a baby", "an infant"),
    "dog": ("a dog", "dogs"),
    "cat": ("a cat", "cats"),
    "pet": ("a pet dog", "a pet cat"),
    "work / office": ("an office", "people working in an office"),
    "school / university": ("a school", "a university campus", "a classroom"),
    "city / urban": ("a city", "an urban street"),
    "beach / coast": ("a beach", "a coastline"),
    "forest / woods": ("a forest", "woodland"),
    "restaurant / cafe / bar": ("a restaurant", "a cafe", "a bar"),
    "museum / gallery": ("a museum", "an art gallery"),
    "airport / station": ("an airport", "a railway station"),
    "eating / dining": ("people eating a meal", "people dining"),
    "cooking / baking": ("someone cooking food", "someone baking"),
    "hiking / walking": ("someone hiking", "people walking"),
    "skiing / snowboarding": ("someone skiing", "someone snowboarding"),
    "music / playing instrument": ("someone playing a musical instrument",),
    "car / vehicle": ("a car", "a motor vehicle"),
    "food / drink": ("food", "a drink"),
    "flowers / plants": ("flowers", "plants"),
    "architecture / buildings": ("architecture", "buildings"),
    "group photo": ("a group of people posing together",),
    "black and white": ("a black and white photograph",),
    "close-up / macro": ("a close-up photograph", "a macro photograph"),
}


def tag_descriptions(tag: str, overrides: dict[str, list[str]] | None = None) -> tuple[str, ...]:
    key = tag.strip().lower()
    custom = next((value for name, value in (overrides or {}).items()
                   if name.strip().lower() == key), None)
    if custom and (cleaned := sanitize_custom_tag_list(custom)):
        return tuple(cleaned)
    return TAG_DESCRIPTIONS.get(key) or tuple(
        part.strip() for part in re.split(r"\s+/\s+", tag) if part.strip()
    )


def fit_tag_threshold(
    scores: np.ndarray,
    labels: np.ndarray,
    default: float = SIMILARITY_THRESHOLD,
    target_precision: float = 0.9,
    min_examples: int = 4,
) -> float:
    """Fit only explicit positive/negative labels, never untagged-as-negative.

    Choose the highest recall meeting the requested precision. Callers should
    evaluate the result on a separate holdout set; training precision is not
    an accuracy guarantee. Sparse or contradictory feedback keeps the default.
    """
    scores = np.asarray(scores, dtype=np.float64)
    labels = np.asarray(labels, dtype=bool)
    valid = np.isfinite(scores)
    scores, labels = scores[valid], labels[valid]
    if labels.sum() < min_examples or (~labels).sum() < min_examples:
        return float(default)
    values = np.unique(scores)
    candidates = np.r_[values[0] - 1e-5, (values[:-1] + values[1:]) / 2]
    best: tuple[float, float, float] | None = None
    for threshold in candidates:
        predicted = scores > threshold
        count = predicted.sum()
        if not count:
            continue
        true_positive = (predicted & labels).sum()
        precision = float(true_positive / count)
        recall = float(true_positive / labels.sum())
        if precision < target_precision:
            continue
        candidate = (recall, precision, float(threshold))
        if best is None or candidate[:2] > best[:2]:
            best = candidate
    return best[2] if best is not None else float(default)


def aggregate_tag_scores(tag_matrix: np.ndarray, image_vectors: np.ndarray) -> np.ndarray:
    """Tag presence in any view/scene, rather than similarity to their average."""
    vectors = np.asarray(image_vectors, dtype=np.float32)
    if vectors.ndim == 1:
        vectors = vectors[None, :]
    if len(vectors) == 0:
        return np.full(len(tag_matrix), -1.0, dtype=np.float32)
    return (tag_matrix @ vectors.T).max(axis=1)


def sanitize_custom_tag_list(raw_tags: Iterable[str]) -> list[str]:
    """Normalize user-provided tag strings while preserving order.

    Whitespace is stripped, empty entries are discarded, and duplicates are
    removed using case-insensitive comparison.
    """
    seen: set[str] = set()
    sanitized: list[str] = []
    for raw in raw_tags:
        if not isinstance(raw, str):
            continue
        cleaned = raw.strip()
        if not cleaned:
            continue
        normalized = cleaned.lower()
        if normalized in seen:
            continue
        seen.add(normalized)
        sanitized.append(cleaned)
    return sanitized


def build_tag_vector_map(
    tags: Sequence[str], descriptions: dict[str, list[str]] | None = None
) -> dict[str, np.ndarray]:
    """Encode the provided tags into normalized CLIP embeddings.

    Encode each description separately with caption prompts, average the
    features, and normalize. A combined UI label never becomes a slash prompt.
    """
    if not tags:
        return {}

    prompts: list[str] = []
    ranges: list[tuple[int, int]] = []
    for tag in tags:
        start = len(prompts)
        for description in tag_descriptions(tag, descriptions):
            prompts.extend((description, f"a photo of {description}",
                            f"a photograph showing {description}"))
        ranges.append((start, len(prompts)))
    embeddings_np = get_clip_encoder().encode_texts(prompts)

    vectors: dict[str, np.ndarray] = {}
    for idx, tag in enumerate(tags):
        start, end = ranges[idx]
        chunk = embeddings_np[start:end]
        averaged = chunk.mean(axis=0)
        norm = np.linalg.norm(averaged)
        if norm > 0:
            averaged /= norm
        vectors[tag] = averaged
    return vectors


def calibrate_tag_thresholds(
    tag_matrix: np.ndarray, sample_embeddings: np.ndarray
) -> np.ndarray:
    """Stable fallback until explicit labels are available for calibration.

    The background sample is retained in the signature for older callers.
    Library composition must not change whether the same photo gets a tag.
    Labeled calibration is provided by fit_tag_threshold().
    """
    return np.full(tag_matrix.shape[0], SIMILARITY_THRESHOLD, dtype=np.float32)


__all__ = [
    "SIMILARITY_THRESHOLD",
    "build_tag_vector_map",
    "calibrate_tag_thresholds",
    "sanitize_custom_tag_list",
    "tag_descriptions",
    "fit_tag_threshold",
    "aggregate_tag_scores",
]
