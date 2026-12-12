"""Download verified CC0 media and prepare an isolated README screenshot profile.

Requires Python 3. Never reads or registers with a personal profile.
Run from the repository root: python scripts/readme_demo.py
"""
import hashlib
import html
import json
from pathlib import Path
import re
import time
import urllib.error
import urllib.parse
import urllib.request

ROOT = Path(__file__).resolve().parents[1]
DEMO = ROOT / "out/readme-demo"
MEDIA = DEMO / "media"
PROFILE = DEMO / "profile"
FILES = [
    "Mountains 736886.jpg",
    "Mountain and Landscape.jpg",
    "Mountains in NV.jpg",
    "San Diego mountains at night (Unsplash).jpg",
    "Beautiful mountainous scenery (Unsplash).jpg",
    "View of lake in forest.jpg",
    "Landscape-nature-forest-lake (24300004076).jpg",
    "Beautiful cliff around beach (Unsplash).jpg",
    "Beach around the coastline (Unsplash).jpg",
    "Beachfront living (Unsplash).jpg",
    "Beach at Sunset - 50134955282.jpg",
    "Coast and beach landscape in U.S.jpg",
    "Beach Scene.jpg",
    "Ocean in Sommaroy.webm",
    "Cloudy Beach.webm",
    "StreamOfFlowingWater.webm",
]


def get(url):
    # Commons adds tracking parameters to original URLs; use the canonical URL.
    if url.startswith("https://upload.wikimedia.org/"):
        url = url.split("?", 1)[0]
    request = urllib.request.Request(url, headers={"User-Agent": "Omoide-README-demo/1.0 (public-domain documentation assets)"})
    for attempt in range(5):
        try:
            with urllib.request.urlopen(request, timeout=120) as response:
                return response.read()
        except urllib.error.HTTPError as error:
            if error.code != 429 or attempt == 4:
                raise
            time.sleep(10 * (attempt + 1))


def main():
    for folder in (MEDIA, PROFILE, DEMO / "appdata/omoide"):
        folder.mkdir(parents=True, exist_ok=True)
    manifest = []
    for index, title in enumerate(FILES, 1):
        query = urllib.parse.urlencode({"action": "query", "format": "json", "titles": "File:" + title, "prop": "imageinfo", "iiprop": "url|extmetadata", "iiurlwidth": 1280})
        data = json.loads(get("https://commons.wikimedia.org/w/api.php?" + query))
        page = next(iter(data["query"]["pages"].values()))
        info = page["imageinfo"][0]
        meta = info["extmetadata"]
        license_name = meta["LicenseShortName"]["value"]
        if license_name != "CC0":
            raise ValueError(f"Refusing non-CC0 file {title}: {license_name}")
        target = MEDIA / title
        download_url = info.get("thumburl", info["url"])
        if title.endswith(".webm"):
            video_query = urllib.parse.urlencode({"action": "query", "format": "json", "titles": "File:" + title, "prop": "videoinfo", "viprop": "derivatives"})
            video_data = json.loads(get("https://commons.wikimedia.org/w/api.php?" + video_query))
            derivatives = next(iter(video_data["query"]["pages"].values()))["videoinfo"][0]["derivatives"]
            webm = [d for d in derivatives if d["src"].endswith(".webm")]
            selected = min(webm, key=lambda d: abs(d["height"] - 480))
            download_url = selected["src"]
        if not target.exists():
            target.write_bytes(get(download_url))
        plain = lambda value: html.unescape(re.sub("<[^>]+>", "", value))
        manifest.append({"file": title, "source": info["descriptionurl"], "original_url": info["url"].split("?", 1)[0],
                         "author": plain(meta.get("Artist", {}).get("value", "Unknown")),
                         "license": license_name, "license_url": "https://creativecommons.org/publicdomain/zero/1.0/",
                         "sha256": hashlib.sha256(target.read_bytes()).hexdigest()})
        print(f"{index}/{len(FILES)} CC0: {title}", flush=True)
        time.sleep(2)
    (DEMO / "sources.json").write_text(json.dumps(manifest, indent=2, ensure_ascii=False), encoding="utf-8")
    static = ROOT / "rust/target/dx/omoide-web/debug/web/public"
    if not (static / "index.html").is_file():
        raise FileNotFoundError("Build the current web frontend first: see rust/crates/omoide-web/README.md")
    config = {"general": {"static_dir": str(static), "media_dirs": [{"path": str(MEDIA), "read_only": True}],
                           "enable_people": True, "update_check_repo": None, "write_xmp_sidecars": False,
                           "write_location_to_files": False, "ffmpeg_path": "C:/bin/ffmpeg.exe" if Path("C:/bin/ffmpeg.exe").exists() else None},
              "scan": {"auto_scan": False, "skip_thumbnails_on_scan": False, "file_settle_seconds": 0},
              "processors": {"face_processor_active": False, "image_embedding_processor_active": False},
              "tagging": {"auto_tagging": False}}
    config_path = PROFILE / "config.yaml"
    if not config_path.exists():
        config_path.write_text(json.dumps(config, indent=2), encoding="utf-8")
    bootstrap = {"active_profile": str(PROFILE), "profiles": [{"name": "README Demo", "path": str(PROFILE)}]}
    (DEMO / "appdata/omoide/bootstrap.yaml").write_text(json.dumps(bootstrap), encoding="utf-8")
    print(f"Prepared {PROFILE}")


if __name__ == "__main__":
    main()
