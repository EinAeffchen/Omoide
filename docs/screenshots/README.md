# README screenshots

The root README gallery shows the current Rust/Dioxus application running against an isolated **README Demo** profile. These are browser captures of the real application, not mockups or intercepted API responses. The profile is stored under ignored `out/readme-demo/`; it is not added to the user's normal bootstrap or library list.

The demo contains 13 downloaded photographs and three downloaded videos from Wikimedia Commons. Every source file was checked through the Commons `imageinfo` API for **CC0**, a public-domain dedication. No payment or attribution is required by CC0; authors and source links are retained here for provenance. The downloaded files include original photographs and Commons-generated 1280px previews; videos use smaller WebM renditions. Files whose live metadata was not CC0 were excluded.

The [source manifest](sources.json) records each file's author, download URL, license and SHA-256 checksum. Albums, tags and favorites were curated through Omoide's API. The semantic search capture uses real CLIP inference against the same demo library. The remaining captures can be reproduced with face processing and embeddings disabled. FFmpeg decodes the downloaded videos for their previews.

| Screenshot | View |
| --- | --- |
| `library-grid.png` | Images, dark theme, comfortable density |
| `home.png` | Home dashboard |
| `media-detail.png` | Full-window landscape viewer and details |
| `videos.png` | Three real CC0 video clips |
| `search-semantic.png` | Media search results for “snowy mountains above a flower meadow” |
| `albums.png` | Curated mountain, water and video albums |
| `tags.png` | Curated tags with photo collages |
| `settings-profiles.png` | Isolated README Demo profile configuration |

Other image files in this directory are historical captures and are not part of the updated README gallery.

## Reproduce

Build the current server and web frontend using the [web](../../rust/crates/omoide-web/README.md) and [native](../../rust/desktop/README.md) build guides. The scripts default to `rust/target/debug/omoide-server[.exe]` and `rust/target/dx/omoide-web/debug/web/public`. Install FFmpeg in PATH (or set the profile's `general.ffmpeg_path`) and Chrome. Install the existing browser-test dependencies:

```sh
npm ci --prefix rust/crates/omoide-web/tests/browser
python scripts/readme_demo.py
node scripts/readme_screens.mjs
```

The Python step needs internet to verify the CC0 metadata and download the media. Wikimedia may rate-limit downloads; the helper retries and reuses completed downloads. It does not silently substitute another license or stock provider.

On Windows, when using a server built to dynamically load ONNX Runtime, set `OMOIDE_DEMO_RUNTIME` to a complete, existing runtime directory before running the capture script:

```powershell
$env:OMOIDE_DEMO_RUNTIME = 'C:/path/to/staged/app'
node scripts/readme_screens.mjs
```

To also reproduce the semantic search capture, set `OMOIDE_DEMO_CLIP_CACHE` to an existing `models/clip` directory containing the complete default `XLM-Roberta-Base-ViT-B-32__laion5b_s13b_b90k` model. The script copies it into the demo's isolated model cache, enables CPU embeddings, processes the library, and checks that the matching photo appears in both the API response and the browser results. Without that variable, it captures the seven other views.

`OMOIDE_DEMO_SERVER` can select another current server executable. The capture script isolates APPDATA/XDG_CONFIG_HOME, verifies the active profile path before writing, and runs on `127.0.0.1:8157`. It checks task completion, media previews, browser errors and horizontal overflow. It writes `out/readme-demo/capture-report.json` and `server.log` and stops its server and browser when finished.

License reference: [CC0 1.0 Universal](https://creativecommons.org/publicdomain/zero/1.0/). The application code and UI retain the project's own license.
