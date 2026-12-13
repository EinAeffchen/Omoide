# Omoide branding

The web wordmarks in `crates/omoide-web/assets/brand` are unchanged copies of
the owner's PNGs supplied in `frontend/public/brand`: ivory for dark mode,
ink for light mode. The UI uses warm charcoal, ivory and terracotta to match.
The repository README uses the same wordmarks with a theme-aware picture element.

`app-icon-source.png` was created with the built-in imagegen tool on 2026-12-12,
using both supplied logos as references. Prompt:

> Create one square application icon for Omoide, matching the two supplied official logos. Use a single large ivory Japanese calligraphy character 思, faithful to the FIRST character in the provided logos, centered on a solid warm charcoal #211e1b square background. Add one restrained terracotta #c06b49 brush crescent at its lower right, inspired by the supplied logo's orange brush stroke. No Latin text, no full wordmark, no extra symbols, no border, no mockup, no gradients, no shadows. Nearly fill the square with the character with 12% safe margin on all sides so it is legible at favicon sizes. Flat square canvas, no rounded corner transparency; keep the textured ink brush aesthetic and warm ivory tone of the official logos. Output a polished clean 1024x1024 icon.

Run `.venv/Scripts/python scripts/rust_port/build_brand.py` from the repository
root to export PNG sizes, the multi-resolution ICO, the touch icon and the
192/512 px web manifest icons. This only converts sizes and formats of the saved
source artwork. Pillow is a development dependency; runtime needs no Python.

The desktop window and native packaging use `app-icon.png` and `favicon.ico`.
The desktop build script also embeds the multi-resolution ICO in Windows MSVC
executables using the Windows SDK resource compiler (override its path with
`RC` when needed), so Explorer and shortcuts display the same branding.
Browser assets are copied by Dioxus from `public/brand` to `/static/brand`.
The icon has its own charcoal background so it works in either browser theme.
