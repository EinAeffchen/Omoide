<div align="center">
  <img src="rust/assets/brand/omoide_header_dark.png" alt="logo" width="200"/>
</div>

[![Buy Me a Coffee](https://img.shields.io/badge/buy%20me%20a%20coffee-donate-yellow?logo=buymeacoffee&style=flat-square)](https://buymeacoffee.com/einaeffchen)

# Omoide
**Offline-first Memory Organization & Intelligent Discovery Engine**

Omoide is a self-hosted, offline-capable photo and video library designed for privacy and longevity. It uses local AI to organize your media, making it searchable and discoverable without sending a single byte to the cloud.

> **Data safety warning**
>
> Always keep verified backups of your media.
> Never import your only irreplaceable originals into any system you did not build and fully validate yourself.

---

## 📥 Download - Now also available on macOS!

**[Download the latest binary release](https://github.com/EinAeffchen/Omoide/releases/latest)**

> #### First launch on macOS
>
> The app is ad-hoc signed but not notarized, so Gatekeeper will block it on the first open.
> 
> 1. Unzip the downloaded `.app.zip` — you'll get `omoide-....app`
> 2. Move it to your **Applications** folder (optional but recommended)
> 3. **Double-click** the app → macOS shows *"cannot be opened because the developer cannot be verified"*
> 4. Open **System Settings → Privacy & Security**, scroll down, and click **Open Anyway**
> 5. Confirm in the dialog — the app opens normally from now on
> 
> Alternatively, right-click (or Control-click) the `.app` → **Open** → **Open** skips the warning in one step.


*Also available as a [Docker container](#-quick-start-docker).*


---

## ✨ Key Features

### 🔒 Private & Offline
- **100% Local**: No cloud services, no subscriptions. Your data stays on your drive.
- **Offline-First**: Works fully offline after the initial model download.
- **Portable**: Run it as a desktop app on Windows/Linux/MacOS or host it via Docker.

### 🧠 Intelligent Organization
- **Face Recognition**: Automatically detects and clusters faces. Name them once, and Omoide finds them everywhere.
- **Semantic Search**: Search for "dog in the snow" or "birthday party" using natural language. Powered by OpenCLIP (Available since 0.6.0 search for known people with free text e.g. "Sam playing Baseball" and Omoide will automatically filter for images of the detected Person named Sam playing Baseball).
- **Auto-Tagging**: Optional AI categorization of your images, default tags exist, new tags can be added manually via config.
- **Co-appearance Graph**: Visualize how people in your library are connected and detecte friendship and family circles based on co-appearance counts.

### ⚡ Powerful Tools
- **Duplicate Detection**: Find and clean up exact or near-duplicates using perceptual hashing.
- **Map View**: Explore your photos on a world map. Edit or add GPS data directly.
- **Video Support**: Scans and plays videos, automatically detecting and extracting scenes for easy preview and free-text search.
- **Orphan Face Management**: Review and merge fragmented face clusters.

### 🛠️ Flexible Management
- **Multiple Profiles**: Switch between different libraries easily.
- **Read-Only Mode**: safely serve your archive to others.
- **Background Tasks**: Robust task management for scanning and processing large libraries.

---

## 📸 Screenshots

| Library Grid | Media Detail |
|:---:|:---:|
| ![Library grid](docs/screenshots/library-grid.png) | ![Media detail](docs/screenshots/media-detail.png) |

| Semantic Search | People Overview |
|:---:|:---:|
| ![Text search](docs/screenshots/search-text.png) | ![People overview](docs/screenshots/people-list.png) |

| Map View | Co-appearance Graph |
|:---:|:---:|
| ![Map](docs/screenshots/map.png) | ![Co-Appearance Graph](docs/screenshots/coappearance-graph.png) |

---

## 🚀 Quick Start (Docker)

Perfect for NAS or always-on servers.

1.  **Copy the template**:
    ```bash
    cp .env.template .env
    cp omoide.env.example omoide.env
    ```

2.  **Configure `.env`**:
    Set your media directories and ports.
    Ensure the folders you set in your .env actually exist in your system, to prevent permission issues on automatic creation.


3.  **Run**:
    ```bash
    docker compose up --build -d
    ```

4.  **Open**: `http://localhost:8123`

The default Dockerfile builds the Rust server and Dioxus web app for amd64 or arm64. SQLite vector search is bundled. The existing media/data mounts, environment file and port remain supported. `make build-image` publishes this Rust image to Docker Hub only when explicitly invoked.

---

## 🖥️ Quick Start (Desktop Development)

The application uses Rust and Dioxus. Start with the [native build guide](rust/desktop/README.md) for platform prerequisites and complete installer/archive builds.

```bash
make rust-tools
make build       # release web bundle and desktop app
make up          # run the staged app
make dev         # rebuild web UI and run
```

The Python build helpers require Python 3.13+. The packaged application runs without Python or Node. Windows builds provision checksum-verified NASM under `out/tools`; Linux/macOS require NASM in PATH for JPEG SIMD. See the guide for ONNX Runtime, FFmpeg, libheif and platform libraries.

`make release` updates the Rust workspace version and changelog, commits and tags, then pushes to start hosted native and CPU/GPU image builds. The optional Python reference environment has an independent tooling version.

### Existing profiles and rollback

Existing databases, thumbnails, models and configuration are reused without reprocessing. Validate an upgrade on a profile copy first. Historical timestamp values are preserved; new record timestamps use UTC, and capture/EXIF wall times retain their existing meaning. See the [beta evidence and timestamp policy](docs/rust-port/BETA.md).

The last Python/React source and packages remain available at [v0.7.9](https://github.com/EinAeffchen/Omoide/releases/tag/v0.7.9). For parity and rollback tools, `python scripts/rust_port/python_reference.py` extracts that pinned local Git tag into ignored `out/python-reference-v0.7.9`. It does not fetch from the network or open a profile. `uv sync --frozen` installs the optional reference dependencies; the Rust product does not use them. Run rollback checks on copies, as described in the beta guide.

---

## 📱 Syncing Photos From Your Phone

Omoide doesn't need its own phone app: let a sync app copy new photos into a folder on your computer, and Omoide's auto-scan imports them from there. Omoide itself stays reachable only from your computer.

**1. Pick an app**

| Phone | App | Notes |
| --- | --- | --- |
| Android | [Syncthing-Fork](https://github.com/Catfriend1/syncthing-android) | Free, encrypted, pairs with Syncthing on your computer via QR code. |
| Android | [FolderSync](https://foldersync.io/) | Uploads to an SMB share / SFTP on your computer. |
| iPhone | [PhotoSync](https://www.photosync-app.com/) | Uploads to SMB / SFTP / WebDAV or its free desktop companion. |
| iPhone | [Möbius Sync](https://www.mobiussync.com/) | Syncthing client for iOS. |

**2. Set up the folder in Omoide**

1. Create a folder for the phone, e.g. `Pictures/Phone/Pixel`, and point the app at it.
2. In Omoide, go to **Configuration → Media directories**, add the folder and tick **Read only**. This way Omoide never changes these files, so they always match the copy on your phone.
3. Enable **Auto scan** and pick an interval (e.g. 15 minutes). New photos show up after the next scan.

**Keep your photos safe**

- **Upload, don't mirror.** Set the app to only *copy* new photos to the computer. With two-way sync, deleting photos on the phone to free up space also deletes them from your computer.
  - FolderSync / PhotoSync: use an "upload only" / "to remote" job and don't enable "delete source" on the computer side.
  - Syncthing: set the phone folder to *Send Only* and the computer folder to *Receive Only*, then enable **Ignore Delete** in the computer folder's advanced settings.
- **Leave "Auto Clean on Scan" off** if you might ever move or remove files on the phone side on purpose.
- **Never forward Omoide's port to the internet.** To sync while away from home, use a VPN such as [Tailscale](https://tailscale.com/) between phone and computer.
- **iPhone:** iOS limits background uploads, so syncing happens when the app gets a chance to run. In PhotoSync, enable an auto-transfer trigger (e.g. when arriving home or when charging) or use a Shortcuts automation.

Omoide skips hidden folders (like Syncthing's `.stversions`) and files that are still being copied, so half-transferred photos are imported once they're complete.

---

## 🧩 How It Works

- **Backend**: [axum](https://github.com/tokio-rs/axum) + [SQLx](https://github.com/launchbadge/sqlx) (SQLite), written in Rust.
- **Vector Search**: [sqlite-vec](https://github.com/asg017/sqlite-vec) for high-performance similarity search.
- **AI Models**:
    - **Vision**: [OpenCLIP](https://huggingface.co/docs/hub/open_clip) models (ONNX exports) for embeddings and search.
    - **Inference**: [ONNX Runtime](https://onnxruntime.ai/) for all models, GPU accelerated via DirectML on Windows.
    - **Faces**: [InsightFace](https://github.com/deepinsight/insightface) (ONNX) for detection and recognition.
    - **Clustering**: [HDBSCAN](https://scikit-learn.org/stable/modules/generated/sklearn.cluster.HDBSCAN.html)/[Chinese Whispers](https://chinese-whispers.readthedocs.io/latest/tutorial/) for grouping faces.
    - **Scene detection**: [scenedetect](https://www.scenedetect.com/)
- **Frontend**: [Dioxus](https://dioxuslabs.com/) (Rust/WebAssembly).

---

## 📄 License

**PolyForm Noncommercial License 1.0.0**
Free for personal, non-commercial use. See `LICENSE.md` for details.

---

## ❤️ Support

Omoide is a passion project maintained in my free time. If it helps you rediscover your memories, consider supporting its development!

[**☕ Buy Me a Coffee**](https://buymeacoffee.com/einaeffchen)
