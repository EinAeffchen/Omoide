"""Download the public real-camera sample set for VERIFY-2 (R14).

Every file comes from a public source with documented terms:

- RAW files from raw.pixls.us, whose uploads are all CC0-1.0
  (uploaders release each file "under the CC0 license into the public
  domain", https://raw.pixls.us/).
- Samsung Galaxy A32 HEIC photos from heic.digital, which offers them "for
  download without restrictions". They are only used as local test input and
  are never committed or redistributed.

Files land in `<target>/<kind>/` (default `E:/omoide-samples`), are checked
against the pinned SHA-256 and listed in `<target>/provenance.json`. Existing
files with the right hash are skipped. Nothing here is committed: the media
stay outside the repository.

    python -I scripts/rust_port/fetch_public_samples.py [--target DIR] [--only raw|heic]
"""
from __future__ import annotations

import argparse
import hashlib
import json
import sys
import urllib.parse
import urllib.request
from pathlib import Path

PIXLS = "https://raw.pixls.us/data/"
PIXLS_TERMS = "CC0-1.0 (raw.pixls.us)"
HEIC_DIGITAL = "https://heic.digital/download-sample/"
HEIC_TERMS = "heic.digital sample, free to download without restrictions; local testing only"

# (make, model, file, sha256). One file per camera, preferring the smallest
# file of a generation; compressed variants where a camera has several.
RAW: list[tuple[str, str, str, str]] = [
    ("Canon", "EOS R5", "Canon_EOS_R5_CRAW_ISO_100_crop_nodual.CR3", "a5f4935e0331cc16003c0b1ab6c657272739e82175557aaae576e78a8262511b"),
    ("Canon", "EOS R6", "Canon_EOS_R6_CRAW_ISO_100_crop_nodual.CR3", "74abb0a113d075ad9887a058082f40dd2a938c4813a08474d82356f11a027778"),
    ("Canon", "EOS M50", "Canon_EOS_M50_CRAW_ISO_100_nocrop_nodual.CR3", "27a88fdae82516ba136e12c2cc9b934f25dbaaac24d64ab4e5517f8524463594"),
    ("Canon", "EOS 90D", "Canon-90D-cRAW-ISO-100.CR3", "c8c918b2d1a53e64d7d5009ebac89a920dbba5f766c2f396bb4ec95312b21034"),
    ("Canon", "EOS R7", "443A0159.CR3", "10a18e3f01ca9cd93408496d3853388ef140830548bfeed4237e40f967eb9d5c"),
    ("Nikon", "Z 8", "Nikon_Z8_high_efficiency_low.NEF", "82df041542b8d328738443bb5ff3373b396e406ecc8cbe7dc3b35252790c53e7"),
    ("Nikon", "Z 9", "Nikon_-_NIKON_Z_9_-_14bit_compressed_(Lossy_High_Efficiency).NEF", "be91bac25573adf7ec6320a542105d87b4fb9c956d7b620ec90d57ac2ae6c3f0"),
    ("Nikon", "Z 6", "DSC_0751.NEF", "8ca94584578b35a422744c1a610174ce37df0691588edfdecaec3111b3fbbb02"),
    ("Nikon", "Z 50", "DSC_0441.NEF", "b25081cf9adcd51fec020b6d227ff094bc0327cbd26d76bad7e1dee3fb4c034a"),
    ("Nikon", "D750", "compressed_12_bit.NEF", "e4a3f85e014275fc0a47600a373af95ec850872a5f6cf87649bcaa42b77ef2e4"),
    ("Nikon", "D850", "Nikon-D850-12bit-compressed.NEF", "ba11bc767b4f67144a8b7b5d27fa0fe2be8e69e5fcc5e0161f80623794f294f4"),
    ("Fujifilm", "X-T3", "AFXT2721.RAF", "95b33021160b239ceb1a09d46a1b29cb60cb7dd47581feb126b337c219091754"),
    ("Fujifilm", "X-T4", "DSCF0268.RAF", "871836938ffa695f4c41765ddb107c2703ce755f7f3ced7e10f9e04746f1734e"),
    ("Fujifilm", "X-H2", "Fuji-X-H2-Compressed-Raw.RAF", "caeadb2666f6c5d9bbe32fbe692c2079b6a7e028f8514a13173f360656d08507"),
    ("Fujifilm", "X100V", "DSCF0734.RAF", "48f2055ab497c687347eee84103d4f48deb016fff711d2810eaf1317e506f621"),
    ("Fujifilm", "X-E2", "DSCF9050.RAF", "7588c70af7fd6be3abcec52546aabcd04e0aafc6541e7f7f50bdc60b60513c57"),
    ("Panasonic", "DC-GH5", "_T012010.RW2", "464b0cfc9c8960d632aba83f8b2f6d021c8e9bece1d18902e3b64eb2f1c6b0cf"),
    ("Panasonic", "DMC-GX80", "P1010041.RW2", "6e9a419c70c2124630912b2934027c635d3871e3d22dd91fed0655d58cfb5382"),
    ("Panasonic", "DC-G9", "PANA2370_1x1.RW2", "fc2d9cc7f821a8e7bd332ae99251b3aec4778c99fe468f00539d56cf8b1c8dd8"),
    ("Panasonic", "DC-S5", "dc-s5_6k4k.RW2", "350f4ad0839383b3e7bcb0feb2dda827fc81e97ab59917df2a1d824bb979234d"),
    ("Olympus", "E-M1MarkIII", "_3160530.ORF", "e9a21175493e9d9e5653aa91f1bd6fbf421aba42b59b4ffe7cd1f7cac2de385c"),
    ("Olympus", "E-M1MarkII", "Olympus_EM1mk2_Standard_20MP.ORF", "4bc52d99e4fbf2f09335a3301a4634bc261a98441edb824434ec069f7026cd71"),
    ("Olympus", "PEN-F", "PenFNormal.orf", "156bf12075c4f69a3e475518f67db9d4010972d8123bdd27ae8c9177b443c374"),
    ("Olympus", "E-M5", "P2082705.ORF", "b2221977cbc6eba0d3b363351072092e5647eaa0d02a5d8432b5d985b29f669f"),
    ("Sony", "ILCE-7M4", "ILCE-7M4_DSC06676_FullFrame-LossLess-Compressed-Small.ARW", "cbbd0930c7d8706dff84c68a2004454266e6fd0d8354f5f76a106b5d776e0223"),
    ("Sony", "ILCE-7M3", "_DSC0009.ARW", "250784580ea527442c09004417bb0eead484f2bf3ee8f9121a776ac65bb50d0f"),
    ("Sony", "ILCE-6400", "DSC00087.ARW", "8a37c80fc47c6026efa2e55279220e79460e2f470b1aa48b440f8f2d47873aa6"),
    ("Pentax", "K-70", "IMGP6854.PEF", "1d64c6aa71680642ba8f00b6f6105df3e66a4534e631f422fbf3316273c4408c"),
    ("Samsung", "NX500", "SAM_2927.SRW", "156e43118811bcecb6fcc600b5f41ee1773c4f00b6a5b2dd72e177e35f6596ab"),
    ("Samsung", "NX mini", "SAM_0295.SRW", "8e1bd19fff8c3b458f63bd6cf0ceda97e708efaf576424cf6c8ebf58eb0c3fc3"),
    ("Apple", "iPhone 12 Pro", "IMG_1361.DNG", "e91e77a4533ed7cce551d83330676ea5c47dd5e55fb38adda7819366afdbdfc2"),
    ("Apple", "iPhone XS", "IMG_1105.dng", "50bc64ee8cfbbfb6c0531e29ab428ff985506a16fe2d1d2e74656f21b54505f6"),
    ("Samsung", "Galaxy S23 Ultra", "20230817_120455.dng", "4f9d1b085b328b6c7ae21437c4106889cb38d52fab604a786091bf5fe5ef3da4"),
    ("Samsung", "SM-G973F", "20191114_225157.dng", "0f9cea817d2a53ee8a2fc741d6961727b536d4f82e2b95dd17ea060e169ab10a"),
]

# (file, sha256): Samsung Galaxy A32 photos (the site's iPhone ones are left
# out: the Google Photos takeout already has thousands of Apple HEIC files).
HEIC: list[tuple[str, str]] = [
    ("sewing-threads.heic", "1b62f2f1969d4bc04bb3e8d094dbdd7c96a070a8692bb305c517c1a78357118b"),
    ("shelf-christmas-decoration.heic", "fbb59e78fac17ab72331da3f4f650a0aade2e55159ab8ac4390899e297dc9f71"),
    ("soundboard.heic", "eca52795e2acb6123f40ef47b59611f1c4d20762bfff443ac929a47800a11a49"),
]


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with open(path, "rb") as stream:
        for chunk in iter(lambda: stream.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def fetch(url: str, target: Path, expected: str) -> str:
    if target.exists() and expected and sha256(target) == expected:
        return expected
    partial = target.with_name(target.name + ".part")
    request = urllib.request.Request(url, headers={"User-Agent": "omoide-sample-fetch"})
    with urllib.request.urlopen(request, timeout=300) as response, open(partial, "wb") as out:
        while chunk := response.read(1 << 20):
            out.write(chunk)
    got = sha256(partial)
    if expected and got != expected:
        partial.unlink()
        raise SystemExit(f"{url}: sha256 {got}, expected {expected}")
    partial.replace(target)
    return got


def safe_name(*parts: str) -> str:
    return "_".join(p.replace(" ", "-") for p in parts)


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--target", type=Path, default=Path("E:/omoide-samples"))
    parser.add_argument("--only", choices=["raw", "heic"])
    args = parser.parse_args()
    entries = []
    if args.only in (None, "raw"):
        (args.target / "raw").mkdir(parents=True, exist_ok=True)
        for make, model, name, expected in RAW:
            url = PIXLS + "/".join(urllib.parse.quote(p) for p in (make, model, name))
            path = args.target / "raw" / safe_name(make, model, name)
            digest = fetch(url, path, expected)
            print(f"{digest}  {path.name}", flush=True)
            entries.append({"file": f"raw/{path.name}", "camera": f"{make} {model}", "url": url,
                            "sha256": digest, "terms": PIXLS_TERMS})
    if args.only in (None, "heic"):
        (args.target / "heic").mkdir(parents=True, exist_ok=True)
        for name, expected in HEIC:
            path = args.target / "heic" / name
            digest = fetch(HEIC_DIGITAL + name, path, expected)
            print(f"{digest}  {path.name}", flush=True)
            entries.append({"file": f"heic/{name}", "camera": "Samsung Galaxy A32",
                            "url": HEIC_DIGITAL + name, "sha256": digest, "terms": HEIC_TERMS})
    # Keep the other kind's entries when only one kind was fetched.
    provenance = args.target / "provenance.json"
    fetched = {e["file"] for e in entries}
    if provenance.exists():
        kept = [e for e in json.loads(provenance.read_text(encoding="utf-8")) if e["file"] not in fetched]
        entries = sorted(kept + entries, key=lambda e: e["file"])
    with open(provenance, "w", encoding="utf-8", newline="\n") as stream:
        json.dump(entries, stream, indent=1)
    print(f"{len(fetched)} files checked, {len(entries)} listed in {provenance}")


if __name__ == "__main__":
    sys.exit(main())
