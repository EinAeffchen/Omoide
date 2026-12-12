# README screenshots

The root README gallery shows the current Rust/Dioxus application running against an isolated **README Demo** profile. These are browser captures of the real application, not mockups or intercepted API responses. The profile is stored under ignored `out/readme-demo/`; it is not added to the user's normal bootstrap or library list.

The demo contains 13 downloaded photographs and three downloaded videos from Wikimedia Commons. Every source file was checked through the Commons `imageinfo` API for **CC0**, a public-domain dedication. No payment or attribution is required by CC0; authors and source links are retained here for provenance. The downloaded files include original photographs and Commons-generated 1280px previews; videos use smaller WebM renditions. Files whose live metadata was not CC0 were excluded.

See [the source manifest](sources.json) for individual file descriptions, authors, original download URLs, license links and SHA-256 checksums of the actual downloaded files. All media retain their source filenames. Albums, tags and favorites were manually curated through the application's API for the demo. These are not automatic tagging or semantic search results. Face processing and embeddings are disabled in this small screenshot profile, so reproducing the gallery does not require AI model downloads. Scanning, metadata processing and thumbnail generation run through the real backend; video thumbnails are decoded from the downloaded clips by FFmpeg.

| Screenshot | View |
| --- | --- |
| `library-grid.png` | Images, dark theme, comfortable density |
| `home.png` | Home dashboard |
| `media-detail.png` | Full-window landscape viewer and details |
| `videos.png` | Three real CC0 video clips |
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

`OMOIDE_DEMO_SERVER` can select another current server executable. The capture script clears inherited `OMOIDE_*` settings, isolates APPDATA/XDG_CONFIG_HOME, verifies the active profile path before any mutations, and runs only on `127.0.0.1:8157`. It fails if that port belongs to another profile. It checks real task completion, media previews, browser exceptions, unexpected HTTP errors, broken images and horizontal overflow. The default Similar tab's expected missing-embeddings 404 is recorded separately; the viewer screenshot shows the populated Tags tab. It writes `out/readme-demo/capture-report.json` and `server.log`, overwrites only the seven gallery PNGs, and stops its own server/browser when finished. The downloaded media, profile and database stay under `out/` for local inspection.

License reference: [CC0 1.0 Universal](https://creativecommons.org/publicdomain/zero/1.0/). The application code and UI retain the project's own license.
