"""Read embedded RAW previews, without developing or modifying originals."""
import io
from pathlib import Path

from PIL import Image

RAW_SUFFIXES = frozenset({".arw", ".cr2", ".cr3", ".nef", ".nrw", ".raf", ".dng", ".rw2", ".orf", ".pef", ".srw", ".raw"})


def open_image(path) -> Image.Image:
    if Path(path).suffix.lower() not in RAW_SUFFIXES:
        return Image.open(path)
    import rawpy
    with rawpy.imread(str(path)) as raw:
        thumb = raw.extract_thumb()
        if isinstance(thumb.data, bytes):
            image = Image.open(io.BytesIO(thumb.data))
            image.load()
            return image
        return Image.fromarray(thumb.data.copy())
