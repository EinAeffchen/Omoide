"""Optional RAM++ ONNX tagger with managed or explicitly configured weights."""
from __future__ import annotations

from pathlib import Path

import numpy as np
from PIL import Image

from app.accelerators import create_onnx_session
from app.ram_models import ram_model_directory


class RamTagger:
    def __init__(self, model_path: str | Path, prefer_gpu: bool = True):
        self.path = Path(model_path)
        self.directory = ram_model_directory(self.path)
        self.tags = [tag.casefold() for tag in
                     (self.directory / "ram_tag_list.txt").read_text(encoding="utf-8").splitlines()]
        self.thresholds = np.loadtxt(self.directory / "ram_tag_list_threshold.txt", dtype=np.float32)
        self.embeddings = np.load(self.directory / "tag_embeddings.npy", mmap_mode="r", allow_pickle=False)
        if self.embeddings.ndim == 2 and len(self.embeddings) % len(self.tags) == 0:
            self.embeddings = self.embeddings.reshape(len(self.tags), -1, self.embeddings.shape[-1])
        if len(self.tags) != len(self.thresholds) or len(self.tags) != len(self.embeddings):
            raise ValueError("RAM label, embedding and threshold files do not agree")
        self.session = create_onnx_session(self.path, prefer_gpu)
        self.label_input_rank = len(next(value.shape for value in self.session.get_inputs()
                                         if value.name == "label_embed"))
        self.index = {tag.casefold(): index for index, tag in enumerate(self.tags)}
        self.signature = f"ram++:{self.path.name}:{self.path.stat().st_size}"

    def predict(self, image: Image.Image | np.ndarray, labels: list[str]) -> dict[str, float]:
        image = Image.fromarray(image) if isinstance(image, np.ndarray) else image
        indexes = [self.index[label] for label in labels if label in self.index]
        if not indexes:
            return {}
        rgb = image.convert("RGB").resize((384, 384), Image.Resampling.BILINEAR)
        pixels = (np.asarray(rgb, dtype=np.float32) / 255).transpose(2, 0, 1)[None]
        rgb.close()
        embeddings = np.asarray(self.embeddings[indexes], dtype=np.float32)
        if self.label_input_rank == 2:
            embeddings = embeddings.reshape(-1, embeddings.shape[-1])
        scores = self.session.run(["tag_scores"], {
            "pixel_values": pixels,
            "label_embed": embeddings,
        })[0][0]
        if len(scores) != len(indexes):
            raise ValueError("RAM output count does not match the requested labels")
        if not np.isfinite(scores).all():
            raise ValueError("RAM returned non-finite scores")
        return {self.tags[index]: float(score) for index, score in zip(indexes, scores)}
