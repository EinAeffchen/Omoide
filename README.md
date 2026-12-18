<div align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="rust/crates/omoide-web/assets/brand/logo-dark.png" />
    <img src="rust/crates/omoide-web/assets/brand/logo-light.png" alt="Omoide" width="280" />
  </picture>
</div>

[![Buy Me a Coffee](https://img.shields.io/badge/buy%20me%20a%20coffee-donate-yellow?logo=buymeacoffee&style=flat-square)](https://buymeacoffee.com/einaeffchen)

# Omoide

**Offline-first Memory Organization & Intelligent Discovery Engine.** A self-hosted photo and video library that makes your folders searchable by meaning, people, places and dates. AI processing runs on your own computer or server.

## Quick start

| Where | Install and open |
| --- | --- |
| Windows x64 | Run the `.exe` installer, or extract the full ZIP and launch `omoide-desktop.exe`. [Windows details](#windows-binary-x64) |
| macOS 14+ on Apple Silicon | Open the DMG and drag Omoide into Applications, or unzip the `.app.zip`. [macOS details](#macos-binary-apple-silicon-macos-14) |
| Linux x64 | Install the `.deb` with `sudo apt install ./your-package.deb`, or make the AppImage executable and launch it. [Linux details](#linux-binary-x64) |
| Docker on Windows, macOS, Linux or NAS | Clone this repo, copy `.env.template` to `.env` and `omoide.env.example` to `omoide.env`, then set your media and data paths in `.env`. Run `docker compose up -d` to pull the latest release image and open [localhost:8123](http://localhost:8123). [Docker steps and commands](#docker-windows-macos-linux-and-nas) |

Get desktop packages from [GitHub Releases](https://github.com/EinAeffchen/Omoide/releases/latest).

1. On desktop, add a photo or video folder under **Configuration → General → Media Directories** and save. Docker uses the media folder mounted at `/app/media`. To add several folders, mount each one below it, such as `/your/photos:/app/media/photos` and `/your/videos:/app/media/videos`.
2. Open **Tasks → Scan for New Files**, then browse **Images** and **Videos**.
3. For semantic search and other AI features, run **Tasks → Process Unindexed Media**. The first run may download necessary models. Run **Cluster Persons** afterward if you want to group detected faces.

[Detailed installation and first-use guide](#detailed-installation-and-first-use)

## What makes Omoide different

Omoide brings several workflows together around a library you control:

- **Keep a folder-based archive.** Point it at existing photo and video directories, including read-only mounts. Profiles hold the index and generated assets separately, so separate family archives or test libraries can have their own settings and database.
- **Search the content of photos and videos.** Local embeddings support natural-language and image-based similarity search. Video scenes are searchable moments, rather than only a filename in a list. Named people can be combined with a description, such as “Sam playing baseball”.
- **Explore people beyond a face label.** Face assignment, similar-person comparisons, timelines and co-appearance graphs help you work through who appears where and with whom. The relationship graph follows shared media; it does not infer a real-world family relationship.
- **Use one library on a desktop or server.** The native shell and Docker deployment share the Rust backend and Dioxus interface. Desktop adds local folder picking and file-opening actions; a server gives other devices browser access.
- **Review and repair the archive.** Duplicate review, missing-file review, blur scores, preview retries and visible background jobs sit alongside everyday browsing. These tools make processing state and cleanup decisions accessible within the library.

The emphasis is a private, searchable personal archive with hands-on organization. Omoide does not provide a cloud storage service, built-in phone synchronization, or multi-user public sharing. Its code uses the **PolyForm Noncommercial** license; free personal use does not mean unrestricted commercial use.

## Browse and rediscover

Home combines configurable widgets for recent media, favorites, highlights, albums and “On this day”. Dedicated image and video grids offer filtering, sorting, favorites, ratings and bulk selection. **Comfortable** and **Compact** density settings adapt the layout to your screen. A grouped, collapsible sidebar keeps Library, Explore, Review and System within reach; narrower screens use a drawer. Light and dark themes and English, German, Japanese and Spanish interfaces are available.

![Current library grid in dark mode, showing the CC0 landscape demo collection](docs/screenshots/library-grid.png)

*The Images view shows the responsive grid, shared toolbar and grouped sidebar.*

![Configurable home dashboard with recent media and favorites](docs/screenshots/home.png)

## View photos and video scenes

The viewer uses the full window, with previous/next navigation, favorites and a collapsible details panel. Inspect metadata, tags and people without leaving your results. Its **More** menu contains export, local file actions, conversion and removal controls; available actions depend on the deployment and folder permissions. If an original or preview is unavailable, the interface explains the problem and offers a retry where recovery is possible.

Videos support playback, extracted scene previews and scene search. FFmpeg supplies decoding and conversion; optional playable copies let you retain an original in its existing format. Codec support depends on the playback environment and media format.

![Full-window photo viewer with the details panel open](docs/screenshots/media-detail.png)

![Video library containing real downloaded CC0 clips](docs/screenshots/videos.png)

## Search by meaning, image, person or tag

Describe a scene in natural language, search for named people or tags, or submit an image to find visually related media. Local OpenCLIP embeddings power semantic retrieval and similar-content suggestions. Scene results can take you to a moment inside a video. Optional automatic tagging provides a vocabulary you can extend with custom tags; manual tags let you organize media deliberately. AI results are suggestions you can review, and depend on the chosen model and completed processing.

To find photos of a person on a train, search for `train` and set **Media type** to **Images**. Open **Filters**, select the person under **Include all of these people**, enter `iPhone` in **Camera model contains**, and select **Apply filters**. This includes different iPhone generations and excludes files without a recorded camera model. You can also narrow results by file size, resolution, format and other metadata.

You can select multiple people to find photos of them together. **Exclude any of these people** hides results linked to anyone on that list. Both detected faces and manual links count. For video scenes, the people filters apply to the whole video. You can still use a saved name directly in a query such as `Anna train`.

![Semantic search results for snowy mountains above a flower meadow](docs/screenshots/search-semantic.png)

## Organize albums, tags, events and places

Build albums from selected media and choose covers. Browse and curate the photo collages on the Tags page. Event clustering groups dated media into occasions, and events can be converted into albums. Places group geotagged media, while the map lets you explore their locations. The location editor supports selecting multiple photos, placing a pin and reviewing the coordinates before saving; writable originals or XMP sidecars can receive the location when configured.

![Albums created from the public-domain demo media](docs/screenshots/albums.png)

![Tags page showing curated tag collages from the demo library](docs/screenshots/tags.png)

## Find people and follow their stories

Face detection and clustering create people you can name and refine. A full-width face grid and an assignment panel with recent people, portraits and search help with manual review. The face review panel supports Undo after assigning or detaching faces. Similar-person cards let you compare people before confirming a manual merge.

Open a photo or video and select **People** to see the actual face crops grouped under each person. Use a timestamp to jump to that face in a video. To correct a match, select the specific face and choose **Assign** or **Detach Faces**. Manual links without a face are labeled separately.

In a photo’s **People** tab, choose **Start face cleanup** to see names on the photo. Dashed boxes mark unassigned faces. Select a box or its matching crop to make a correction. Choose **Finish face cleanup** to return to normal viewing. Switching tabs, hiding details or leaving the photo also turns off the overlay. If the boxes on an older scan appear misplaced, toggle **Use original photo coordinates for older scans**. This changes only the display for that session.

**Cluster Persons** checks existing people for duplicates on every run. When quality scores are available, a face needs at least 0.65 detection confidence and 0.5 frontality to serve as a reference. Stricter seed settings still apply. Side views and less certain detections can join a person if they meet both the face matching and person merge thresholds. Uncertain faces stay available for manual review.

Automatic merges require supporting reference faces from at least two media items per person. Reference faces in the same photo or video frame block a merge. Naming, favoriting, tagging or manually linking a person protects their record when an unnamed duplicate is merged. Two such protected records stay separate. Running the task again does not split faces already grouped together.

A person's page brings together their media, faces and timeline, including manually recorded events and yearly dates. The relationship graph starts with direct co-appearances, can expand up to five steps, and filters by minimum shared photos. Highlight a person to trace their neighbors, zoom or fit the graph, and choose whether edge counts are visible. Display-only changes preserve your graph positions and viewport.

## Review quality and manage processing

Review duplicate groups, blurry images, short videos, low-resolution media, missing dates, missing files and broken media. Distinguish removing a database record from deleting an original file. Read-only folders and presentation mode provide different controls: folder read-only protects those originals; Docker presentation mode hides write operations in the interface and guards interactive write routes. It is not a replacement for filesystem permissions or a backup.

**Tasks** shows background jobs, progress, failures and cancellation. Individual saved processor runs can be paused and resumed, letting you reprocess an archive in stages. Configuration controls processors, models, tagging, scanning, video behavior and home widgets. Desktop profiles let you switch between independent libraries; Docker uses the profile in its `/app/data` mount.

![Profile configuration showing the isolated README Demo library](docs/screenshots/settings-profiles.png)

## Detailed installation and first use

Keep verified backups of your originals and profile data. Desktop packages contain the native app and web interface.

### Windows binary (x64)

1. Open the [release downloads](https://github.com/EinAeffchen/Omoide/releases/latest) and download the **Windows x64 installer (`.exe`)** or **complete Windows ZIP**.
2. Run the installer and launch **Omoide** from the Start menu. For the ZIP, extract **all** files to a permanent folder and run `omoide-desktop.exe` inside it. Keep `dist/` and the bundled DLLs beside the executable.
3. The app uses **Microsoft Edge WebView2**. If it is missing, install Microsoft's [Evergreen WebView2 Runtime](https://developer.microsoft.com/en-us/microsoft-edge/webview2/) and launch again.
4. Follow [First use](#first-use-add-your-photos-and-videos) below. The desktop app starts its own local server; you do not need to enter a port.

### macOS binary (Apple Silicon, macOS 14+)

1. Download the **Apple Silicon DMG** or **`.app.zip`** from the [release downloads](https://github.com/EinAeffchen/Omoide/releases/latest).
2. Open the DMG and drag the app to **Applications**, or unzip the app ZIP and move the `.app` there. Launch Omoide from Applications.
3. Releases are ad-hoc signed, rather than notarized. If macOS blocks the first launch, attempt to open the app once, then go to **System Settings → Privacy & Security → Open Anyway** and confirm. See Apple's [instructions for opening a blocked app](https://support.apple.com/en-us/102445).
4. Follow [First use](#first-use-add-your-photos-and-videos). Intel Mac desktop distribution is not currently part of the hosted release targets; use Docker on an Intel Mac.

### Linux binary (x64)

Download a **`.deb`**, **AppImage**, or **complete `.tar.gz` archive** from the [release downloads](https://github.com/EinAeffchen/Omoide/releases/latest). Linux desktop builds use GTK 3 and WebKitGTK 4.1. Ubuntu 24.04 is the hosted build/test baseline; other distributions need compatible runtime libraries.

**Debian/Ubuntu package:** open a terminal in the download folder, replace the example filename with the downloaded filename, then launch Omoide from your application menu:

```sh
sudo apt install ./your-package.deb
```

**AppImage:** replace the example filename with the downloaded filename:

```sh
chmod +x ./your-package.AppImage
./your-package.AppImage
```

On Ubuntu 24.04, an AppImage may also need `sudo apt install libfuse2t64`. If FUSE is unavailable, extract and run it:

```sh
./your-package.AppImage --appimage-extract
./squashfs-root/AppRun
```

**Portable archive:** extract the complete `.tar.gz`, open a terminal in the extracted app folder, and run `./omoide-desktop`. Keep the bundled libraries and `dist/` together. Follow [First use](#first-use-add-your-photos-and-videos).

### Docker (Windows, macOS, Linux and NAS)

Use Docker Desktop with **Linux containers** on Windows/macOS, or Docker Engine with the **Compose v2 plugin** on Linux/NAS. The image supports **amd64 and arm64**. Docker Desktop needs permission to share your media and data folders. On a NAS, use the equivalent bind mounts and port mapping in its container manager.

#### 1. Get the project and create the configuration

Install Git, then run these commands in PowerShell or a Linux/macOS terminal:

```sh
git clone https://github.com/EinAeffchen/Omoide.git
cd Omoide
```

**Windows PowerShell:**

```powershell
Copy-Item .env.template .env
Copy-Item omoide.env.example omoide.env
New-Item -ItemType Directory -Force C:/Omoide/data
```

**Linux/macOS:**

```sh
cp .env.template .env
cp omoide.env.example omoide.env
mkdir -p "$HOME/Omoide/data"
```

#### 2. Edit `.env`

Replace both paths with **existing absolute folders** on your computer. Use forward slashes for Windows paths. The data folder stores the database, thumbnails, models and other generated files; an SSD is recommended. On Linux/NAS, make it writable by the container user (UID/GID 1000 by default).

```dotenv
PORT=8123
HOST_MEDIA_DIR=C:/Users/YourName/Pictures
HOST_DATA_DIR=C:/Omoide/data
ENV_FILE=omoide.env
```

Linux example: `HOST_MEDIA_DIR=/home/yourname/Pictures` and `HOST_DATA_DIR=/home/yourname/Omoide/data`. macOS example: `/Users/yourname/Pictures` and `/Users/yourname/Omoide/data`. Do not put literal `$HOME` or placeholder text in these values.

For a host filesystem mount that prevents original-file changes, append `:ro` to the media mapping in `docker-compose.yml`:

```yaml
volumes:
  - ${HOST_MEDIA_DIR}:/app/media:ro
  - ${HOST_DATA_DIR}:/app/data
```

#### 3. Start Omoide and open it

```sh
docker compose up -d
```

The first start downloads the latest release image, `ghcr.io/einaeffchen/omoide:latest`, and needs internet access. Open **[http://localhost:8123](http://localhost:8123)** on this computer, or `http://<server-LAN-IP>:8123` from another device on the same network. The container automatically scans its mounted **`/app/media`** folder when you run the scan. Continue with [First use](#first-use-add-your-photos-and-videos).

Useful commands, run from the same project folder:

```sh
docker compose logs -f omoide   # startup and processing logs
docker compose stop            # stop; keep files and profile data
docker compose up -d           # start again
```

To update, back up the data folder, then run `docker compose pull` and `docker compose up -d`. Keep the data mount to retain your library. For additional media folders, add bind mounts such as `/your/videos:/app/media/videos` under `/app/media`; Omoide scans that tree.

Every release also publishes versioned images, `ghcr.io/einaeffchen/omoide:<version>-cpu` and `:<version>-gpu`. To stay on one version, replace `:latest` in `docker-compose.yml` with the versioned tag listed by that release. To build the image from your checkout instead, run `docker compose -f docker-compose.yml -f rust/compose.yaml up --build -d`.

#### NVIDIA GPU (optional)

The GPU image runs AI processing with CUDA 13 and TensorRT. It needs:

- **Linux amd64** with Docker Engine, or **Windows** with Docker Desktop on WSL2. The image is also built for arm64 (NVIDIA SBSA hosts) but has not been tested on ARM GPU hardware.
- An NVIDIA GPU of the **Turing generation (GTX 16 / RTX 20) or newer**. Older GPUs such as Pascal (GTX 10) are not supported by TensorRT 10.
- An NVIDIA driver from the **R580 branch or newer**, which CUDA 13 requires. Check the driver version with `nvidia-smi` on the host.
- The [NVIDIA Container Toolkit](https://docs.nvidia.com/datacenter/cloud-native/container-toolkit/latest/install-guide.html) on Linux, so that Docker can pass the GPU to containers. Docker Desktop with the WSL2 backend includes GPU support.

Start the GPU variant with the extra Compose file:

```sh
docker compose -f docker-compose.yml -f docker-compose.gpu.yml up -d
```

Use both `-f` options for every later `docker compose` command, such as `pull` or `logs`. The first processing run builds TensorRT engines for each model, which takes several minutes; they are kept in the data folder and reused afterwards. Without a usable GPU the image falls back to the CPU. TensorRT FP16 can be enabled with `OMOIDE_TENSORRT_FP16=1` in `omoide.env`; it is faster and uses less GPU memory, but face similarities can shift slightly, so enable it before building people.

The CPU image works without a GPU. See [GPU acceleration](#gpu-acceleration) for how the desktop apps compare. Keep a server on a trusted network or behind a VPN; Omoide is not an internet-facing account/sharing service.

### GPU acceleration

Omoide uses your GPU automatically when it can and falls back to the CPU otherwise. The desktop apps need no extra components for this, only a current graphics driver.

| | Windows desktop | macOS desktop | Linux desktop | Docker GPU image | Docker CPU image |
| --- | --- | --- | --- | --- | --- |
| **AI models**: semantic search embeddings, face detection and recognition, RAM++ tagging | DirectML on any DirectX 12 GPU; [TensorRT](#tensorrt-on-windows-optional) if you install it | CoreML | CPU | TensorRT and CUDA (NVIDIA) | CPU |
| **Video conversion** to MP4 copies | NVENC, Intel QSV or AMD AMF | VideoToolbox | NVENC or QSV, if your FFmpeg supports it | NVENC | CPU |

- Storing and searching the index, grouping faces into people, and converting videos live during playback always use the CPU.
- Automatic video conversion is off by default; enable it in Configuration. Videos the hardware encoder rejects are converted in software.
- To use only the CPU, set `prefer_gpu: false` under `processors` in the profile's `config.yaml` and restart Omoide.

**Check what is used:** open `logs/omoide.log` in the profile's data folder and look for lines such as `Loaded visual/model.onnx with providers ['DmlExecutionProvider', 'CPUExecutionProvider']`. The first name is the one doing the work: `DmlExecutionProvider` is DirectML, `TensorrtExecutionProvider` is TensorRT, `CoreMLExecutionProvider` is CoreML. If only `CPUExecutionProvider` is listed, the GPU is not used.

In Windows Task Manager, DirectML work appears under **3D** or **Graphics**, not under CUDA or Compute. To tell it apart from drawing the interface, open the **Details** tab and add the **GPU** column: processing belongs to `omoide-desktop.exe`, the interface to `msedgewebview2.exe`.

#### TensorRT on Windows (optional)

With an NVIDIA GPU, the Windows app can run its AI models with TensorRT instead of DirectML. Omoide detects it at startup; there is no setting. Results stay practically the same, so nothing needs to be processed again.

Time per model run on an RTX 3060:

| Model | CPU | DirectML (default) | TensorRT | TensorRT FP16 |
| --- | --- | --- | --- | --- |
| Image embedding (CLIP ViT-B/32) | 16 ms | 3.9 ms | 2.5 ms | 1.4 ms |
| Face detection | 27 ms | 6.7 ms | 5.4 ms | 3.2 ms |
| Face recognition, per face | 32 ms | 6.0 ms | 3.6 ms | 1.6 ms |
| RAM++ tagging | 1370 ms | 850 ms | 610 ms | 620 ms |

Processing as a whole speeds up less, because reading and decoding files takes time too. The first run builds an engine for each model, which takes up to a few minutes; engines are kept in the models folder and rebuilt after a TensorRT or GPU change.

You need a GTX 16 / RTX 20 or newer GPU, an NVIDIA driver from the R580 branch or newer, and about 4 GB of disk space for NVIDIA's libraries. Omoide does not include them; NVIDIA's license terms apply.

1. With [Python 3](https://www.python.org/downloads/) installed, download the libraries in PowerShell. These are the versions Omoide was tested with:

   ```powershell
   $dir = "$env:LOCALAPPDATA\omoide-tensorrt"
   py -m pip install --no-deps --target $dir --extra-index-url https://pypi.nvidia.com `
     tensorrt-cu13-libs==10.16.1.11 nvidia-cuda-runtime==13.2.86 nvidia-cublas==13.2.2.2 nvidia-cudnn-cu13==9.23.2.1
   ```

2. Add their folders to your user `PATH` with this single command:

   ```powershell
   [Environment]::SetEnvironmentVariable("Path", "$([Environment]::GetEnvironmentVariable('Path', 'User'))".TrimEnd(";") + ";$env:LOCALAPPDATA\omoide-tensorrt\tensorrt_libs;$env:LOCALAPPDATA\omoide-tensorrt\nvidia\cu13\bin\x86_64;$env:LOCALAPPDATA\omoide-tensorrt\nvidia\cudnn\bin", "User")
   ```

   To check it, open a **new** PowerShell window and run `where.exe nvinfer_10.dll`. It should print a path.

3. Close Omoide and start it again from the Start menu or the new window; windows that were already open keep the old `PATH`. Start processing and check the log for `TensorrtExecutionProvider` as described above. If TensorRT can't be used, the log gives the reason in a line starting with `Not using TensorRT`, for example the libraries that are missing, and Omoide keeps using DirectML.

Existing installations of TensorRT 10, CUDA 13 and cuDNN 9 work as well. `nvinfer_10.dll`, `nvonnxparser_10.dll`, `cudart64_13.dll`, `cublas64_13.dll` and `cudnn64_9.dll` must all be in folders on `PATH`; `where.exe nvinfer_10.dll` shows whether Windows finds one. TensorRT 11 is not supported.

**FP16** uses half precision: it is faster and uses less GPU memory, but face similarities can shift slightly, so enable it before building people. Run `[Environment]::SetEnvironmentVariable("OMOIDE_TENSORRT_FP16", "1", "User")` in PowerShell and restart Omoide. It has no effect on DirectML.

To go back to DirectML, remove the three folders from `PATH` and delete `%LOCALAPPDATA%\omoide-tensorrt`.

### First use: add your photos and videos

These steps apply to every installation method above.

1. Open **System → Configuration** in the sidebar. Under **General → Media Directories**, add an absolute folder path. The desktop app has a **Browse** button. Docker scans `/app/media` automatically; mount additional media beneath that path.
2. On desktop, enable **Read only** for folders whose originals Omoide should never change. In Docker, use the `:ro` media mount shown above. Save the configuration. This still allows Omoide to build its database and previews in the separate data folder.
3. Open **Tasks** at the right end of the top bar and choose **Scan for New Files**. Wait for the scan to finish; then open **Images** or **Videos** in the sidebar.
4. In **Tasks**, choose **Process Unindexed Media** to extract metadata, create embeddings for semantic search, detect faces and run enabled tagging processors. Initial AI model downloads need internet and can be large; processing a large library takes time. Once the required models are cached, local AI and browsing work offline. Online map tiles and place lookup still need network access.
5. To group detected faces, run **Cluster Persons** in Tasks. Open **People** to name people and review face assignments. You can disable face processing and other processors in Configuration if you do not need them.
6. Try a description in the top search bar, such as **“a lake surrounded by mountains”**. Semantic search needs completed image embeddings. Use **Select** in a grid for bulk actions; open a photo for the full viewer and its details panel.

To pick up later additions automatically, enable **Auto Scan** in Configuration's **Scan** tab and choose an interval. To import phone photos, use a phone sync tool to copy them into a configured folder, then let Omoide scan it. Omoide does not supply a phone backup app; the folder sync tool controls transfers and deletion behavior.

## Data, upgrades and technical details

The application is written in Rust: **axum** serves the API, **SQLx/SQLite** stores the index, **sqlite-vec** provides vector search, and **Dioxus/WebAssembly** renders the interface. **ONNX Runtime** runs local image/text and face models; **FFmpeg** handles video. Models and bundled native components have their own terms; see [third-party notices](THIRD_PARTY_NOTICES.md).

Desktop configuration starts under `%APPDATA%\omoide` on Windows, `~/Library/Application Support/omoide` on macOS, and `~/.config/omoide` on Linux (or `$XDG_CONFIG_HOME/omoide`). Profiles may live elsewhere. Back up the complete profile, configuration and original media. Models and generated thumbnails are separate from the original files.

Existing profiles can reuse databases, thumbnails, models and configuration without wholesale reprocessing. Validate upgrades on a copy first. Historical timestamps are preserved; new record timestamps use UTC and capture/EXIF wall times keep their existing meaning. The frozen Python/React version remains available at [v0.7.9](https://github.com/EinAeffchen/Omoide/releases/tag/v0.7.9).

For building from source and platform prerequisites, see the [native build guide](rust/desktop/README.md) and [web build guide](rust/crates/omoide-web/README.md). Local Windows checks do not establish support on every machine.

## Contributing

If you use an AI agent to prepare a pull request, start with [AGENTS.md](AGENTS.md). It explains where to make changes, how to test with a disposable library and which checks to run before submitting.

## License

[PolyForm Noncommercial License 1.0.0](LICENSE.md): free for personal, non-commercial use.
