"""Export browser and desktop icon sizes from the saved Omoide icon.

Uses Pillow for format/size conversion only. No app imports or profile access.
Run with the development environment: .venv/Scripts/python scripts/rust_port/build_brand.py
"""
from pathlib import Path
import shutil

from PIL import Image

ROOT = Path(__file__).resolve().parents[2]
BRAND = ROOT / "rust/assets/brand"
PUBLIC = ROOT / "rust/crates/omoide-web/public/brand"


def main():
    PUBLIC.mkdir(parents=True, exist_ok=True)
    with Image.open(BRAND / "app-icon-source.png") as source:
        image = source.convert("RGB")
        if image.width != image.height:
            raise ValueError("The application icon must be square")
        for name, size in (
            ("favicon-16.png", 16), ("favicon-32.png", 32),
            ("apple-touch-icon.png", 180), ("icon-192.png", 192), ("icon-512.png", 512),
        ):
            image.resize((size, size), Image.Resampling.LANCZOS).save(PUBLIC / name, optimize=True)
        image.resize((1024, 1024), Image.Resampling.LANCZOS).save(BRAND / "app-icon.png", optimize=True)
        # RGBA: the image crate cargo-packager uses on macOS rejects RGB PNG entries
        # in an .ico ("The PNG is not in RGBA format!").
        image.convert("RGBA").save(BRAND / "favicon.ico", sizes=[(s, s) for s in (16, 24, 32, 48, 64, 128, 256)])
    shutil.copyfile(BRAND / "favicon.ico", PUBLIC / "favicon.ico")
    print("Exported Omoide browser, touch and desktop icons")


if __name__ == "__main__":
    main()
