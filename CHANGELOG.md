# Changelog

User-facing changes per release. Add entries under "Unreleased" as you go;
`make release` turns that section into the new version's release notes.

## [Unreleased]

### Added

### Changed

- Configuration says why **Save configuration** is unavailable while tasks are queued or running.
- On macOS, CoreML now runs only in the desktop app with the GPU setting on. Before, it also ran with the setting off and in the server, where it could fail ViT-L-14 searches and indexing and leave large model copies in the temporary folder.

### Fixed

- Find Duplicates only matches videos whose lengths are within half a second of each other, so a slow-motion copy is no longer grouped with its original. The next run also regroups stored groups that mix lengths. The Duplicates page shows each video’s length.

## [1.1.3] - 2026-12-24

### Fixed

- **Newest photo** and **Oldest photo** on **Unassigned Faces** now sort faces by capture date, including faces loaded while scrolling.

## [1.1.2] - 2026-12-18

### Added

- In a photo’s People tab, choose **Start face cleanup** to see names and unassigned faces on the photo. Select boxes to correct matches. If boxes are misplaced on older scans, try **Use original photo coordinates for older scans**. Hiding details or leaving the tab or photo switches the overlay off.
- Pick people to include or exclude in media, scene and uploaded-image searches. Results must include everyone selected and exclude anyone on the exclusion list. Face matches and manual links both count. Scene filters use the people linked to the whole video.
- People filters show IDs for unnamed people and people with the same name. Selecting someone for inclusion removes them from the exclusion choices and vice versa.
- Narrow CLIP media and scene searches by camera make or model, resolution, file size, format and other media filters. Enter part of a model name such as “iPhone” to include multiple generations. The same filters can narrow uploaded-image matches without uploading the file again.
- Filter Images, Videos, Favorites and a person’s media by camera make and model. Files without the requested camera metadata are excluded.
- The viewer’s People tab shows the actual faces matched to each person, distinguishes manual links and lets you reassign or detach individual faces. Select a timestamp to check a video frame.
- Open the selected person from the face assignment panel to check their profile, then go back to the same search and selected faces.
- Sort a person’s media by date, filename, resolution, file size, duration or views. Combine people and tags with media type, file extension, byte size, resolution, orientation, duration, favorites and filename filters.
- Filter Images, Videos and Favorites by file size in bytes or by one or more file extensions.

### Changed

- Informational and success notifications disappear after four seconds. Hovering or focusing pauses dismissal. Errors, warnings and messages with actions stay available.
- Returning to a person restores their tab, media filters, face view and relationship graph controls. People search, the media viewer, Highlights, review filters and Configuration also remember your last view during the session.

### Fixed

- Opening media, exporting an XMP sidecar or starting a conversion no longer leaves a duplicate notification behind the viewer.
- Correcting face matches in the viewer refreshes people searches and clears affected faces from saved review selections and Undo.
- Media type filters now apply across all pages of text search results. Searches containing only a person’s name can load additional pages.
- Switching between searches resets the filter form to match the current results. Changing media type keeps your other filter entries.
- Opening a candidate from Similar People and going back keeps your selections. People who are no longer candidates are excluded from the merge.
- Open folder now checks all configured media locations for the file before falling back to an existing folder. Opening a file or folder no longer looks up relative paths in the server’s working directory. Windows Explorer handles paths containing spaces.
- Closing the viewer returns to the previous page without adding a duplicate history entry. Paged lists restore your scroll position after loading.
- A person’s media grid now shows existing favorites correctly and refreshes the appearance count after unmatching media.
- Filtering a tag by media type now searches every page, including matches beyond the first batch.

## [1.1.1] - 2026-12-16

### Added

- Sort tags by name, creation order, or total uses across media and people. The Tags page and tag search results remember the same choice.
- Set text search strictness separately for each CLIP model in **Configuration → AI**. Clear a field to use that model’s default. Changes take effect without rebuilding the index.

### Changed

- Removing a tag from its last media item or person now deletes the tag from the library. Automatic tagging still remembers which tags you removed from each item.
- Text search and automatic tagging now use defaults tuned for each CLIP model. Auto Tags can reuse existing search embeddings and RAM++ scores for unchanged photos.

### Fixed

- Background updates no longer erase a name while you type. Unsaved edits also survive a failed save.
- Changing the search in a person picker clears the previous selection and hides old matches while new results load.
- Autocomplete now lets you finish composing text with an input method before Enter selects a suggestion.
- Filtering a text search by person now applies the same matching threshold as a library-wide search.
- **Cluster Persons** now uses clearer, more frontal views to establish a person and requires a stronger match for side views. It checks for duplicate people again after assigning the remaining faces, including on repeat runs. Two separately named or curated people stay separate.

## [1.1.0] - 2026-12-16

### Added

- The Windows desktop app can run its AI models with NVIDIA TensorRT, including the optional FP16 mode. It is used automatically when TensorRT 10, CUDA 13 and cuDNN 9 are installed; otherwise the app keeps using DirectML, and the log gives the reason. The README explains the setup and what it changes.
- The README has a GPU acceleration section that compares the desktop apps and Docker images.

### Changed

- The Windows download is roughly 55 MB larger, because it now contains the files that connect Omoide to TensorRT.

## [1.0.1] - 2026-12-15

### Changed

- The standalone server's `--temporary-profile` option is replaced by `--default-profile`, which switches to the default profile before starting.

### Fixed

- When the last used profile is unavailable, for example because its drive is disconnected, Omoide now offers to switch to the default profile. Previously it opened a read-only temporary profile without access to Configuration, so there was no way to choose another profile. The unavailable profile stays in the profile list.

## [1.0.0] - 2026-12-15

### Highlights

- Omoide 1.0 is the Rust and Dioxus version of Omoide: one native desktop app for Windows, macOS on Apple silicon and Linux, plus CPU (amd64, arm64) and NVIDIA GPU Docker images on ghcr.io. The Python/React app stays frozen at v0.7.9 for rollback.
- The interface is available in English, German, Japanese and Spanish. It follows the system or browser language and can be changed from the language menu.
- A new look: calligraphy branding, warm paper and charcoal themes, serif headings and matching application icons.

### Upgrading

- Back up your profile folder before upgrading. Existing libraries open in place, and the database upgrade runs on first start and can resume if interrupted.
- Libraries created before per-model CLIP indexes ask once to confirm which CLIP model created their vectors. Until then, semantic search, auto-tagging and new embeddings are paused. Configuration → AI suggests the likely model.
- Rolling back to 0.7.x is supported. If you switch to a different CLIP model in 1.0, files embedded after the switch have no vectors that 0.7.x can use.
- Face models are still downloaded from InsightFace on first use, under InsightFace's non-commercial research terms.
- Third-party terms are in THIRD_PARTY_NOTICES.md, and the license texts of all bundled Rust crates are in THIRD_PARTY_LICENSES.md. Both ship with every package.

### Platforms

- Tested on Windows: the desktop app, the server with Chrome, and the amd64 GPU image under Docker Desktop/WSL2 (NVIDIA RTX 3060). The amd64 and arm64 CPU images pass their checks.
- The GPU image needs a Linux host with the NVIDIA Container Toolkit, an NVIDIA driver from the R580 branch or newer, and a Turing (GTX 16 / RTX 20) or newer GPU.
- The macOS and Linux desktop packages are built and smoke-tested in CI but have not yet been tested on physical machines. There is no Intel Mac package.

### Added

- Pause and resume library-wide individual processor runs, including forced reprocessing. Progress survives restarts, and completed files are skipped when resuming.
- Select from four CLIP models in Configuration. Replacement indexes build in the background before activation. Tasks can pause, resume, or cancel a build.
- TensorRT FP16 is available as an opt-in mode with its own engine and timing cache. On an RTX 3060, face processing runs about 1.8× faster and uses about 40 % less GPU memory. Face similarities can shift slightly from FP32, so it is best enabled before people are built.

### Changed

- Docker images are published together with the desktop packages: a version's images appear only once all its installers have built, and the release notes list the image tags.
- The default `docker-compose.yml` now pulls the latest release image, `ghcr.io/einaeffchen/omoide:latest`, instead of building locally. Update with `docker compose pull`. NVIDIA GPU users add `-f docker-compose.gpu.yml`, which uses `:latest-gpu`. Images are now published as `ghcr.io/einaeffchen/omoide` (previously `omoide-rust`).
- The desktop app installs as **Omoide** instead of "Omoide Rust Preview". On Windows, uninstall the preview afterwards; your profiles and settings are kept.
- The Activity button is now called **Tasks** and sits at the right end of the top bar, next to the panel it opens.
- Libraries created before per-model CLIP indexes now explain why semantic search, auto-tagging and embedding are paused. Configuration → AI suggests the model that most likely created the existing vectors (the configured model, or the default RoBERTa-base) and activates it after one confirmation.
- Face Recognition settings explain that the face models are downloaded from InsightFace on first use and link to InsightFace's model terms (non-commercial research only).
- Statistics count what the library shows. Unreadable and missing files are reported separately, with links to review them.
- New calligraphy branding with ivory logos in dark mode, ink logos in light mode, warm paper and charcoal surfaces, terracotta controls and serif page headings.
- Matching browser favicons, home-screen icons and desktop application icons.
- Clearer relationship graphs with direct connections by default, readable portrait spacing, person highlighting, photo filters and zoom controls.
- Updated translations cover the Rust library, viewer, Tasks panel, and Configuration screens.
- Faster processing for RAW photos with full-size embedded previews (such as CR2, DNG, NEF), and faster thumbnail regeneration for large JPEGs.
- Faster person clustering and merging of similar persons in large libraries, with the same results.
- The desktop app groups faces into people with the same method as the Docker image. On a large test library this made fewer wrong assignments (12 instead of 20), kept far fewer people split across several entries, and clustered about 6× faster. Existing people are kept; new faces are grouped with the new method. Its settings now appear under Face Recognition → Manual on the desktop too.

### Fixed

- The arrows of the language and search-category menus no longer sit against their borders.
- German, Japanese and Spanish now also cover the CLIP model settings, the notice for libraries whose CLIP model must be confirmed, and messages from the server such as "Media not found" or why a task cannot start.
- Rolling back to Omoide 0.7.x after upgrading keeps semantic search complete: media embedded by 1.0 are also written where 0.7.x looks for them, as long as the library keeps the CLIP model it had before the upgrade.
- Olympus and OM System ORF photos import with their full-size preview and camera details.
- Saved configuration files can be read again by Omoide 0.7.x, so rolling back to an older version keeps working after changing settings such as automatic video conversion.
- Camera names no longer show stray characters for cameras that pad them with hidden bytes, such as some Samsung models.
- Portrait phone videos and rotated photos are stored with their displayed size, so the Portrait and Landscape filters and the size shown on cards are right for newly imported files.
- Narrowing the window while deep in a large library no longer makes the page scroll on its own.
- Saving configuration applies it immediately. Profile changes wait for queued and active work, while paused runs stay with the profile that created them.
- Repeated task requests reuse an equivalent queued or running job. Cancelling returns the saved task status and progress, and keeps results already written to the library.
- Database upgrades preserve existing tag feedback and can resume after a partial upgrade. Startup and profile switching now report incompatible databases before using them.
- An unavailable profile no longer resets the saved selection. Reconnect the drive and retry, or open an empty temporary profile with scanning and changes disabled.
- Windows executables now embed the application icon for Explorer and shortcuts.
- Person timelines no longer skip photos or events when a day spans multiple pages. Yearly events paginate once per occurrence, including dates between photos.
- Interrupted model downloads retry, and valid model caches work offline. Missing CLIP files and incomplete InsightFace packs are repaired when accessed.
- Tag filters return each matching item once. Filename and tag search paginate, and image search accepts uploads up to 64 MiB.
- Short videos can regenerate previews from their first frame. A failed preview keeps the existing thumbnail.
- Unchanged XMP files keep their timestamps. Sidecar exports preserve packet wrappers, comments, and existing IPTC sublocations.
- Missing-file cleanup respects folder boundaries. Duplicate cleanup reports original file outcomes and retains groups with unresolved members.
- Video conversion now uses NVENC on NVIDIA GPUs, which the encoder check previously missed. Videos the hardware encoder rejects, such as frames wider than 4096 pixels, are converted in software instead of failing.

## [0.7.10] - 2026-12-12

### Changed

- The default Docker, Make and release paths now use the Rust/Dioxus application. The Python/React reference remains frozen at v0.7.9 for rollback and parity checks.
- JPEG builds require SIMD support; exact vectorized area resizing improves photo import and processing throughput.
- CPU-only inference workers sleep between requests, reducing contention with photo preparation when multiple models are loaded.

### Fixed

- Missing media previews now explain whether the original is missing or preview generation failed. Retry regenerates the preview and preserves unrelated processing errors.

## [0.7.9] - 2026-12-11

### Fixed

- Profile registration, switching and removal recognize symlink aliases of the same directory, preventing duplicate profile entries on macOS and Linux.
- Rust macOS release builds explicitly link Clang's runtime for the bundled CoreML execution provider.

## [0.7.8] - 2026-12-11

### Added

- Rust photo/video library: filename, capture/import time, resolution, file size, views and video-length ordering; resolution, orientation, filename, favorite and video-length filters with shareable URLs.

- GitHub release builds for Rust desktop packages on Windows x64, Linux x64 and macOS Apple Silicon, with native WebView startup checks, complete archives, installers and checksums.
- Tag-triggered Rust CPU/GPU container builds for amd64 and arm64, published with versioned tags to GitHub Container Registry.

- Rust desktop preview with an in-process server, native folder browsing, startup diagnostics, single-instance focus and Windows installer packaging.

- Initial Rust/Dioxus frontend foundation with existing page URLs, responsive navigation, runtime feature flags, light/dark theme, and a typed API client.
- Shared Dioxus UI components and an interactive demo with keyboard navigation, dialogs, autocomplete, notifications, and infinite loading; verified in Chrome at desktop and mobile sizes.
- Dioxus map and relationship graph components with clustered media markers, location selection, weighted relationships, and an API-backed demo; verified in Chrome using an isolated Rust server.
- Dioxus task manager with job and processor controls, progress, cancellation, skipped-file details, and shared background-task completion updates.
- Dioxus Home, Images, Videos and Favorites pages with cursor paging, sorting, folder/camera filters, home widgets, favorite controls, and bulk album/processor actions; verified in Chrome at desktop and mobile sizes.
- Dioxus media details with image zoom/pan, video playback and conversion fallback, scene navigation/editing, tags, faces, EXIF, processor actions, XMP export and confirmed deletion; verified in Chrome using disposable media.
- Dioxus media, people, tag and scene search with paging, filters, saved sorting, cached navigation and image upload; includes upload cancellation/errors, person favorites, and confirmed tag deletion.
- Dioxus people pages with filtering, profile edits, face curation, similarity merges, timelines, tags, relationship graphs and acknowledged media export; verified in Chrome using an isolated Rust server.
- Dioxus albums, events, places, highlights, tags and map pages, including album selection actions, event conversion, location search and guarded geotag editing with write-protection feedback.
- Dioxus maintenance pages for duplicates, blur, untagged media, short videos, low resolution, missing EXIF dates, missing files and broken media, with filtered bulk confirmations, master selection, retryable errors and thumbnail recovery.

- Dioxus configuration and statistics pages with persistent settings, face presets, widgets, processor controls, profile management, directory/video acknowledgements, charts and linked library breakdowns. All 31 product pages are implemented.

- Completed frontend validation against the Rust backend: every product page plus real CLIP text, image and scene search, verified in Chrome with disposable data.
- Optional Rust CPU Docker image for amd64 and arm64, with the Dioxus frontend, persistent data/model caches, HEIC/video support and the existing Compose/env-file interface.
- Rust GPU Docker flavor with CUDA 13, TensorRT acceleration, persistent engine caches and automatic CPU fallback when no GPU is available.
- Standalone Rust test Compose setup with CPU/NVIDIA options, a sample-media folder, a separate persistent data volume and localhost access on port 18123.

### Changed

- Person media filters expand below the toolbar; suggested faces show similarity bars beneath portraits. Close-match merge explains the configured threshold and lists the exact people to be merged.

- `make release` keeps the Rust workspace and Python version files synchronized; `make push` starts hosted builds without requiring local Docker.

- Size-optimized Dioxus release bundle (under 0.8 MB Brotli) and windowed scrolling for large libraries, retaining selection, navigation and an optional full list.

- Reworked Rust app layout. Navigation is grouped into Library, Explore, Review and System, and the sidebar can be hidden. Background work appears under Activity. Each grid has its own Select button and a Comfortable/Compact density switch, and grids add columns on wide windows.
- The media viewer fills the window and has one toolbar: back, previous/next with position, favorite, details and a More menu. The details panel can be collapsed.
- Face review keeps the grid in place while you assign faces. A side panel offers recent and frequent people as portraits, assignments apply immediately with Undo, and similar people are shown as comparison cards before merging.
- Adding locations: the pin's tip marks the exact spot, photos that already have a location are shown on the map, several photos can be placed at once, and Save/Cancel stay visible.

### Fixed

- Rust desktop history controls stay within the app session and are disabled at startup when no previous page exists.
- Face-review selection, loaded pages, assignment choice, Undo and scroll survive source-media inspection; narrow screens have enough scroll space above the assignment panel.
- Video library sorting now follows the selected ordering.

- Launching an incomplete Rust desktop build now shows an actionable missing-web-bundle message instead of leaving a blank window.
- Rust app: the Tags page shows a grid of tag collages, Unassigned Faces uses the full width, missing previews show a placeholder with Retry instead of a broken image, and Missing Files shows readable dates.

## [0.7.7] - 2026-12-04

### Added

- XMP sidecar import during scans, including ratings, labels, keywords, titles, descriptions, and GPS; existing photos refresh when their sidecars change.
- Optional XMP sidecar writing and on-demand export, including people as standard keywords and person metadata, plus city and country metadata for exchange with Tinge and other editors.
- "Open in Tinge" action in media details when a Tinge executable is configured.
- RAW photo support using embedded previews for display, thumbnails, faces, and CLIP, plus links from exported derivatives to their RAW originals.
- Guide for syncing photos from your phone into Omoide (README → "Syncing Photos From Your Phone").
- Optional local RAM++ photo tagging alongside CLIP, with detector and photo coverage controls in Tagging settings.
- RAM++ model files download automatically in the background when enabled without a local model override; Tagging settings show download progress and setup errors.
- Full-image and multiple-view photo tagging modes, with cached features kept separate from search embeddings.
- Persistent tag corrections: removed tags stay excluded from automatic tagging, adding them again restores them as manual tags, and future runs can learn cutoffs from explicit feedback.

### Changed

- RAW location writes always use XMP sidecars, leaving originals untouched. Enabling "Write XMP Sidecars" also redirects location writes for other photo formats to sidecars.
- Linked RAW derivatives are excluded from duplicate detection.
- Scans skip hidden folders (e.g. Syncthing's `.stversions`), so old file versions kept by sync tools are no longer imported as duplicates.
- Scans skip files that changed within the last minute (`scan.file_settle_seconds`), so photos still being copied in are imported once they're complete instead of as broken files.
- Small people thumbnails are slightly larger on desktop and show name-only captions; full names and media counts remain available on hover.
- Automatic tagging includes person, man, and woman, uses clearer descriptions for combined labels, and replaces library-relative cutoffs with model-specific presets and feedback-based calibration.
- Video tagging checks individual scene embeddings so brief subject appearances are not lost in an averaged video embedding.
- Re-running tagging removes automatic tags that no longer match while preserving manual tags and remembered rejections.

### Fixed

- Tag lists, tag details, search results, and other relevant views refresh after manual edits and completed tagging jobs without restarting the application, including jobs that finish between task polls.
- Custom tagging correctly reuses existing tags, queues additional tag batches instead of discarding them while another job runs, and reports model startup failures instead of leaving tasks pending.

## [0.7.6] - 2026-10-21

### Added

- Videos the browser can't play (e.g. HEVC, AVI, WMV) can be converted with ffmpeg: on the fly while playing, or automatically after scans into a playable copy or replacing the original (Configuration → Video).
- Map editor: filter un-located media by folder and choose the order (recently added, date taken, folder & file name).
- Map editor: folders and files Omoide can't write locations into are marked with a lock and the reason (read-only media directory, OS permissions, read-only drive).
- "Write Locations into Files" setting: when off, locations set in the map editor are only stored in Omoide's database, which also works for read-only media directories.

### Changed

- The map editor now also lists media without any EXIF data, and no longer lists files missing from disk.
- Locations set by hand are kept when EXIF data is extracted again.

### Fixed

- Saving a location to a write-protected file now explains why it failed.
