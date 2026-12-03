# Omoide ↔ Tinge interop: Omoide-side work

Tinge (the RAW editor and catalog, github.com/EinAeffchen/Tinge) is fully independent of Omoide
and contains no Omoide-specific code. Both apps exchange data only through standard
**XMP sidecars** (`<photo>.xmp` next to the photo). Tinge writes them only when its
*Write XMP sidecars automatically* setting is on, or on demand. It writes standard metadata
only, never develop settings, and never modifies originals.

Tinge on its side:
- reads newer sidecars (with a conflict badge);
- turns people and place names found in XMP into keywords;
- treats a metadata-only change to an original as not changing the photo.

The items below are the work needed in Omoide.

## Needed

All four required items and the two optional items below are implemented.

1. **Read XMP sidecars on scan.** Read:
   - `xmp:Rating`; −1 means rejected;
   - `xmp:Label`;
   - `dc:subject` and hierarchical `lr:hierarchicalSubject`;
   - `dc:title` and `dc:description`;
   - `exif:GPSLatitude` and `exif:GPSLongitude`.

   Re-read a sidecar when its mtime changes, and map the fields to Omoide's favorites, tags and
   geodata.
2. **Write XMP sidecars instead of originals.** Add a setting that writes rating, tags and GPS
   to the sidecar, as an alternative to `write_location_to_files`. For RAW files, never write
   into the original.
3. **Export people and places as XMP**, so Tinge gets them without any coupling:
   - person names as keywords under `People|<Name>` (`lr:hierarchicalSubject` plus a flat
     `dc:subject`) and as `Iptc4xmpExt:PersonInImage`;
   - places as `photoshop:City`, `photoshop:Country` and `Iptc4xmpCore:Location`.
4. **"Open in Tinge".** An action on a media item that launches `tinge-app <path>`, with the
   Tinge executable path set in config. Hidden when it isn't configured.

## Optional

5. **RAW visibility:** catalog RAW files (ARW, CR2, CR3, NEF, RAF, DNG, …) using their embedded
   JPEG preview for thumbnails, faces and CLIP, so RAWs Tinge imports appear in Omoide.
6. **Derivatives:** recognize Tinge exports (via `xmpMM:DerivedFrom`, or the shared base file
   name) and stack or link them with their RAW instead of treating them as duplicates.

## Usage and behavior

- Scans import both new and existing media's sidecars when their nanosecond mtime changes.
  `<photo>.xmp` takes precedence; `<stem>.xmp` is also accepted. Invalid sidecars are logged
  and skipped. Originals do not need to be reprocessed for metadata changes.
- Ratings 1–5 map to favorites, 0 is unrated, and −1 remains rejected (not a favorite).
  The exact rating, label, title and description are retained and exposed in the media API.
  Flat and hierarchical keywords become tags. Only previously imported tags are removed
  on a subsequent sidecar edit; local tags remain.
- Enable **Write XMP Sidecars** in General settings (`general.write_xmp_sidecars`, default
  false) for automatic favorite/tag/GPS writes and refreshed people/place exports during
  scans. This takes precedence over `write_location_to_files`. RAW GPS writes always use
  sidecars, including with the legacy setting. Both settings off keeps edits in the database.
- The media header's **Export XMP sidecar** action (`POST /api/media/{id}/xmp`) exports
  current tags, face/manual people, rating and places on demand. Unknown XMP properties,
  including develop settings, survive exports. Writes use an atomic replacement and respect
  configured read-only media directories. Malformed sidecars are never overwritten.
- Set **Tinge executable** (`general.tinge_executable`) to the executable path without
  arguments. **Open in Tinge** appears in media details and launches `[executable, path]`
  without a shell. Launching is limited to local sessions outside Docker.
- RAW files use LibRaw via `rawpy` to extract embedded JPEG/bitmap previews for display,
  thumbnails, faces, hashes and CLIP. Files with no supported embedded preview report a
  processing error; Omoide does not develop them. Preview dimensions are cataloged.
- Scans link exports to an unambiguous RAW via sidecar `xmpMM:DerivedFrom` file paths or
  document IDs, then fall back to the same stem in the same directory. Media details expose
  `derived_from_id` with a **View RAW original** link. Linked derivatives are excluded from
  duplicate detection and removed from existing duplicate groups. Ambiguous names stay unlinked.

Validation: `python -m unittest discover -s tests -v` exercises XMP round trips, refresh,
read-only and malformed files, scan integration, migration upgrade/downgrade, derivative
linking, RAW preview extraction and literal/local-only Tinge launches. RAW extraction and
Tinge launches use mocks; testing against real cameras and a running Tinge remains a manual check.
