"""XMP sidecars (P3-5 reference).

Writes `fixtures/out/xmp/xmp.json`:
- `roundtrip`: `ET.tostring(ET.fromstring(doc), encoding="utf-8",
  xml_declaration=True)` per document (`null`: ParseError)
- `read_tree`: whether `read_tree` accepts a sidecar
- `values`: `values(read_tree(doc), name)`
- `coordinate`: `coordinate(text, latitude)` (`null`: ValueError)
- `export`: `export_sidecar` on a fresh or existing sidecar: the bytes, the
  error, whether the file was (re)written. With the port's F100 fix patched
  in (PLAN.md §16.1): a non-favorite exports its own rating, not
  `min(0, rating)`
- `import`: `import_sidecar` sequences; per step the media fields, the
  `ExifData` columns and `xmp_state` afterwards (or the error, with the
  media rolled back like the scanner's savepoint)
- `gps_sidecar`: `update_exif_gps` on a RAW path
- `link`: `link_derivatives` decisions

Paths inside a case use `{dir}` for the case's folder. Every sidecar gets a
fixed mtime before a step, so `xmp_state.stamp` is reproducible.

Runs on a throwaway profile through `_isolate`; touches only temp folders.

    .venv/Scripts/python -I -W ignore scripts/rust_port/dump_xmp_fixtures.py
"""
from __future__ import annotations

import json
import os
import sys
import tempfile
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _isolate import REPO_ROOT, assert_isolated, isolate  # noqa: E402

FIXTURES = REPO_ROOT / "docs" / "rust-port" / "fixtures"
OUT = FIXTURES / "out" / "xmp"

# app.xmp.NS (checked against the module in main(); needed before import)
NS = {
    "x": "adobe:ns:meta/", "rdf": "http://www.w3.org/1999/02/22-rdf-syntax-ns#",
    "xmp": "http://ns.adobe.com/xap/1.0/", "dc": "http://purl.org/dc/elements/1.1/",
    "lr": "http://ns.adobe.com/lightroom/1.0/", "exif": "http://ns.adobe.com/exif/1.0/",
    "photoshop": "http://ns.adobe.com/photoshop/1.0/",
    "Iptc4xmpExt": "http://iptc.org/std/Iptc4xmpExt/2008-02-29/",
    "Iptc4xmpCore": "http://iptc.org/std/Iptc4xmpCore/1.0/xmlns/",
    "xmpMM": "http://ns.adobe.com/xap/1.0/mm/",
    "stRef": "http://ns.adobe.com/xap/1.0/sType/ResourceRef#",
}
NS_ATTRS = " ".join(f'xmlns:{p}="{uri}"' for p, uri in NS.items())
BASE_MTIME_NS = 1_600_000_000_000_000_000


def body_doc(body: str) -> str:
    return f'<x:xmpmeta {NS_ATTRS}><rdf:RDF><rdf:Description>{body}</rdf:Description></rdf:RDF></x:xmpmeta>'


ADOBE = """<?xpacket begin="\ufeff" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/" x:xmptk="Adobe XMP Core 7.0-c000 1.000000, 0000/00/00-00:00:00        ">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <!-- edited by hand -->
  <rdf:Description rdf:about=""
    xmlns:xmp="http://ns.adobe.com/xap/1.0/"
    xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/"
    xmlns:dc="http://purl.org/dc/elements/1.1/"
    xmlns:xmpMM="http://ns.adobe.com/xap/1.0/mm/"
    xmlns:stRef="http://ns.adobe.com/xap/1.0/sType/ResourceRef#"
    xmp:Rating="2"
    xmp:CreatorTool="Adobe Photoshop Lightroom Classic 12.0 (Windows)"
    crs:Exposure2012="+0.35"
    crs:Note="a &amp; b&#10;second	tab &quot;q&quot;"
    xmpMM:DocumentID="xmp.did:abc">
   <xmpMM:DerivedFrom stRef:filePath="photo.nef"/>
   <crs:ToneCurve>
    <rdf:Seq>
     <rdf:li>0, 0</rdf:li>
     <rdf:li>255, 255</rdf:li>
    </rdf:Seq>
   </crs:ToneCurve>
   <dc:subject>
    <rdf:Bag>
     <rdf:li>old</rdf:li>
    </rdf:Bag>
   </dc:subject>
   <crs:Text><![CDATA[x < y & z]]></crs:Text>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>"""

ROUNDTRIP = [
    ADOBE,
    "\ufeff" + ADOBE.split("\n", 1)[1],
    '<a xmlns="urn:d" xmlns:u="urn:u" u:k="1\n2" plain="x\ty" q=\'"\'>t1<!--c-->t2<b/>&lt;z&gt;<?pi x?>tail</a>',
    '<r>&#65;&#x42;&#169; &amp; &gt; &quot;&apos; <c>&#x1F600;</c>after</r>',
    '<r xmlns:p="urn:one"><p:x><p:y xmlns:p="urn:two" p:a="1"/></p:x></r>',
    '<r xmlns:dc="urn:not-dc" xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><dc:x rdf:about="" xml:lang="de"/></r>',
    '<r>\r\nline1\r\nline2\rline3</r>',
    '<r a="&lt;&amp;&gt;" b="\r\n"/>',
    '<r><e></e><f> </f><g>x</g>  </r>  ',
    '<?xml version="1.0" encoding="UTF-8"?>\n<!-- lead -->\n<r>x</r>\n<!-- trail -->\n',
    '<r xmlns:z="urn:z" z:b="1" xmlns:a="urn:a" a:c="2"><z:k/><y:m xmlns:y="urn:y"/></r>',
    '<r>]]&gt; &#13;</r>',
    # parse errors
    "not XML",
    "<a><b></a>",
    "<a/><b/>",
    "<a>&nope;</a>",
    "<p:a/>",
    "<a x='1' x='2'/>",
    "",
    "<a>",
]

VALUE_DOCS = {
    "elements": body_doc(
        '<xmp:Rating>4</xmp:Rating><xmp:Label>Red</xmp:Label>'
        '<dc:title><rdf:Alt><rdf:li xml:lang="ja">別</rdf:li><rdf:li xml:lang="x-default">Title</rdf:li></rdf:Alt></dc:title>'
        '<dc:description><rdf:Alt><rdf:li xml:lang="en">First</rdf:li><rdf:li xml:lang="de">Zweite</rdf:li></rdf:Alt></dc:description>'
        '<dc:subject><rdf:Bag><rdf:li>travel</rdf:li><rdf:li></rdf:li><rdf:li>b</rdf:li></rdf:Bag></dc:subject>'
        '<lr:hierarchicalSubject><rdf:Seq><rdf:li>Places|Tokyo</rdf:li></rdf:Seq></lr:hierarchicalSubject>'
        '<photoshop:City/><photoshop:Country><rdf:Bag/></photoshop:Country>'
    ),
    "attributes": f'<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmlns:dc="http://purl.org/dc/elements/1.1/"><rdf:Description xmp:Rating="-1" xmp:Label="Blue"><xmp:Rating>3</xmp:Rating></rdf:Description><rdf:Description xmp:Label="Second"><dc:subject><rdf:li>loose</rdf:li></dc:subject></rdf:Description></rdf:RDF>',
    "adobe": ADOBE,
}
VALUE_NAMES = ["xmp:Rating", "xmp:Label", "dc:title", "dc:description", "dc:subject",
               "lr:hierarchicalSubject", "photoshop:City", "photoshop:Country", "xmpMM:DocumentID"]

COORDINATES = [
    ("35,30,0N", True), ("139.75E", False), ("-12.5", True), ("0,30W", False), ("91N", True),
    ("NaN", True), ("12,60N", True), ("12E", True), (" 12,30.5 s ", True), ("1_0", True),
    ("1__0", True), ("-0", True), ("inf", False), ("1e1", True), ("12,", True), ("", True),
    ("N", True), ("180W", False), ("180.0001E", False), ("+5", True), ("--5", True),
    ("12,30,59.999S", True), ("12,-1", True), ("0x10", True), ("1.5e-3N", True), ("12, 30 ,15N", True),
    ("-12,30", True), ("12.,.5", True), (".5", True), ("infinity", False), ("-nan", True),
]


def fields(media) -> dict:
    exif = media.exif
    return {
        "rating": media.rating, "is_favorite": bool(media.is_favorite), "label": media.label,
        "title": media.title, "description": media.description,
        "tags": [t.name for t in media.tags],
        "exif": None if exif is None else {
            "lat": exif.lat, "lon": exif.lon, "city": exif.city, "country": exif.country,
            "location_set_manually": bool(exif.location_set_manually), "extracted": bool(exif.extracted),
        },
        "xmp_state": media.xmp_state,
    }


def templated(value, folder: Path):
    """Replace the case folder with `{dir}` in strings (recursively)."""
    if isinstance(value, str):
        return value.replace(str(folder), "{dir}")
    if isinstance(value, list):
        return [templated(v, folder) for v in value]
    if isinstance(value, dict):
        return {k: templated(v, folder) for k, v in value.items()}
    return value


class Case:
    """A temp folder with a configured media dir and an in-memory DB."""

    def __init__(self, read_only=False):
        from sqlmodel import Session, SQLModel, create_engine
        from app.config import settings
        from app.config.schema import GeneralSettings

        self.temp = tempfile.TemporaryDirectory()
        self.folder = Path(self.temp.name)
        general = GeneralSettings(data_dir=self.folder,
                                  media_dirs=[{"path": str(self.folder), "read_only": read_only}])
        self.config = patch.object(settings, "general", general)
        self.config.start()
        self.engine = create_engine("sqlite://")
        SQLModel.metadata.create_all(self.engine)
        self.session = Session(self.engine)

    def close(self):
        self.session.close()
        self.engine.dispose()
        self.config.stop()
        self.temp.cleanup()

    def media(self, name="photo.nef", **values):
        from app.models import ExifData, Media, Tag
        path = self.folder / name
        path.write_bytes(b"original file bytes")
        tags = values.pop("tags", [])
        exif = values.pop("exif", None)
        media = Media(path=str(path), filename=name, size=path.stat().st_size, **values)
        self.session.add(media)
        self.session.commit()
        for t in tags:
            media.tags.append(Tag(name=t))
        if exif is not None:
            media.exif = ExifData(media_id=media.id, **exif)
        self.session.commit()
        return media

    def write(self, name: str, doc: str | bytes | None, step: int):
        path = self.folder / name
        if doc is None:
            path.unlink(missing_ok=True)
            return
        path.write_bytes(doc.encode("utf-8") if isinstance(doc, str) else doc)
        stamp = BASE_MTIME_NS + step * 1_000_000_000
        os.utime(path, ns=(stamp, stamp))


IMPORTS = [
    {"name": "refresh_and_ownership", "media": {"tags": ["local"]}, "steps": [
        {"file": "photo.nef.xmp", "doc": body_doc(
            '<xmp:Rating>4</xmp:Rating><xmp:Label>Red</xmp:Label><dc:title><rdf:Alt><rdf:li xml:lang="ja">別</rdf:li><rdf:li xml:lang="x-default">Title</rdf:li></rdf:Alt></dc:title><dc:description>Description</dc:description><dc:subject><rdf:Bag><rdf:li>travel</rdf:li><rdf:li>local</rdf:li></rdf:Bag></dc:subject><lr:hierarchicalSubject><rdf:Bag><rdf:li>Places|Tokyo</rdf:li></rdf:Bag></lr:hierarchicalSubject><exif:GPSLatitude>35,30N</exif:GPSLatitude><exif:GPSLongitude>139,45E</exif:GPSLongitude><photoshop:City>Tokyo</photoshop:City>')},
        {"same": True},
        {"file": "photo.nef.xmp", "doc": body_doc('<xmp:Rating>-1</xmp:Rating><dc:subject><rdf:Bag><rdf:li>new</rdf:li><rdf:li>b</rdf:li><rdf:li>a</rdf:li></rdf:Bag></dc:subject>')},
        {"file": "photo.nef.xmp", "doc": body_doc('<dc:subject><rdf:Bag><rdf:li>new</rdf:li></rdf:Bag></dc:subject>')},
    ]},
    {"name": "attribute_form_and_stem", "media": {}, "steps": [
        {"file": "photo.xmp", "doc": '<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:xmp="http://ns.adobe.com/xap/1.0/"><rdf:Description xmp:Rating="-1" xmp:Label="Blue" /></rdf:RDF>'},
        {"file": "photo.nef.xmp", "doc": body_doc('<xmp:Rating> +3 </xmp:Rating>')},
    ]},
    {"name": "invalid_gps_rolls_back", "media": {"rating": 2}, "steps": [
        {"file": "photo.nef.xmp", "doc": body_doc('<xmp:Rating>5</xmp:Rating><exif:GPSLatitude>NaN</exif:GPSLatitude><exif:GPSLongitude>12E</exif:GPSLongitude>')},
        {"file": "photo.nef.xmp", "doc": body_doc('<xmp:Rating>6</xmp:Rating>')},
        {"file": "photo.nef.xmp", "doc": body_doc('<xmp:Rating>abc</xmp:Rating>')},
        {"file": "photo.nef.xmp", "doc": "not XML"},
        {"file": "photo.nef.xmp", "doc": '<x:xmpmeta xmlns:x="adobe:ns:meta/"/>'},
        {"file": "photo.nef.xmp", "doc": '<!DOCTYPE x><x/>'},
        {"file": "photo.nef.xmp", "doc": body_doc('<xmp:Rating>1_0</xmp:Rating>')},
    ]},
    {"name": "gps_lifecycle", "media": {"exif": {"lat": 1.0, "lon": 2.0, "city": "Old", "country": "Land", "extracted": True}}, "steps": [
        {"file": "photo.nef.xmp", "doc": body_doc('<exif:GPSLatitude>1</exif:GPSLatitude><exif:GPSLongitude>2</exif:GPSLongitude>')},
        {"file": "photo.nef.xmp", "doc": body_doc('<exif:GPSLatitude>12,30,30S</exif:GPSLatitude><exif:GPSLongitude>-77.25</exif:GPSLongitude><photoshop:Country>Peru</photoshop:Country>')},
        {"file": "photo.nef.xmp", "doc": body_doc('<xmp:Label>no gps</xmp:Label>')},
        {"file": "photo.nef.xmp", "doc": body_doc('<photoshop:City>Lima</photoshop:City>')},
    ]},
    {"name": "no_exif_row", "media": {}, "steps": [
        {"file": "photo.nef.xmp", "doc": body_doc('<photoshop:City>Paris</photoshop:City>')},
        {"file": "photo.nef.xmp", "doc": body_doc('<exif:GPSLatitude>48.85N</exif:GPSLatitude><exif:GPSLongitude>2.35E</exif:GPSLongitude>')},
        {"file": "photo.nef.xmp", "doc": None},
        {"file": "photo.nef.xmp", "doc": body_doc('')},
    ]},
    {"name": "derived_from", "media": {}, "steps": [
        {"file": "photo.nef.xmp", "doc": body_doc('<xmpMM:DocumentID>xmp.did:1</xmpMM:DocumentID><xmpMM:OriginalDocumentID>xmp.did:0</xmpMM:OriginalDocumentID><xmpMM:DerivedFrom stRef:documentID="src" stRef:filePath=""><stRef:filePath>file:///C:/a%20b/photo.nef</stRef:filePath></xmpMM:DerivedFrom>')},
        {"file": "photo.nef.xmp", "doc": body_doc('<xmpMM:DerivedFrom rdf:parseType="Resource"><rdf:Description stRef:originalDocumentID="orig"><stRef:documentID>nested</stRef:documentID></rdf:Description></xmpMM:DerivedFrom>')},
        {"file": "photo.nef.xmp", "doc": ADOBE},
    ]},
    {"name": "title_removed", "media": {"title": "Mine", "label": "Keep"}, "steps": [
        {"file": "photo.nef.xmp", "doc": body_doc('<dc:title><rdf:Alt><rdf:li>Only</rdf:li></rdf:Alt></dc:title>')},
        {"file": "photo.nef.xmp", "doc": body_doc('<xmp:Rating>0</xmp:Rating>')},
        {"file": "photo.nef.xmp", "doc": body_doc('')},
    ]},
]

EXPORTS = [
    {"name": "fresh_minimal", "media": {}, "people": [], "existing": None},
    {"name": "full", "media": {"is_favorite": True, "rating": 5, "label": "Red", "title": "A <title> & \"more\"",
                               "description": "line1\nline2\ttab", "tags": ["landscape", "Places|Tokyo", "a|b"],
                               "exif": {"lat": -35.5, "lon": 139.75, "city": "Tokyo", "country": "Japan"}},
     "people": ["Alice & Bob", " ", "", "Zed", "Alice & Bob"], "existing": None},
    {"name": "onto_adobe", "media": {"rating": 3, "tags": ["new"], "exif": {"lat": 0.1, "lon": -0.0}},
     "people": ["Émile"], "existing": ADOBE},
    {"name": "onto_test_doc", "media": {"is_favorite": True, "rating": 5, "tags": ["landscape"],
                                        "exif": {"lat": -35.5, "lon": 139.75, "city": "Tokyo", "country": "Japan"}},
     "people": ["Alice & Bob"],
     "existing": body_doc('<xmp:CreatorTool>Tinge</xmp:CreatorTool><xmpMM:DerivedFrom stRef:documentID="source"/>')},
    {"name": "rating_negative", "media": {"rating": -1, "is_favorite": True, "exif": {"lat": 12.3456789012345}}, "people": [], "existing": None},
    {"name": "rating_not_favorite", "media": {"rating": 4, "is_favorite": False, "exif": {"city": "Only"}}, "people": [], "existing": None},
    {"name": "unknown_namespaces", "media": {"label": "x"}, "people": [],
     "existing": '<x:xmpmeta xmlns:x="adobe:ns:meta/" xmlns="urn:default"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><other/><rdf:Description xmlns:z="urn:z" z:a="1" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:Label="old"/><rdf:Description><xmp:Label xmlns:xmp="http://ns.adobe.com/xap/1.0/">two</xmp:Label></rdf:Description></rdf:RDF></x:xmpmeta>'},
    {"name": "malformed", "media": {}, "people": [], "existing": "not XML"},
    {"name": "no_description", "media": {}, "people": [], "existing": '<x:xmpmeta xmlns:x="adobe:ns:meta/"/>'},
    {"name": "stem_sidecar", "media": {"label": "Blue"}, "people": [], "existing_file": "photo.xmp",
     "existing": '<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description/></rdf:RDF>'},
    {"name": "read_only", "media": {}, "people": [], "existing": None, "read_only": True},
]

GPS = [
    {"name": "fresh", "lat": 35.5, "lon": 139.75, "existing": None},
    {"name": "small", "lat": 1e-05, "lon": -123456.789e-3, "existing": None},
    {"name": "onto_attribute", "lat": -0.0, "lon": 0.1 + 0.2,
     "existing": '<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:exif="http://ns.adobe.com/exif/1.0/"><rdf:Description exif:GPSLatitude="1N"><exif:GPSLongitude>2E</exif:GPSLongitude></rdf:Description></rdf:RDF>'},
    {"name": "onto_adobe", "lat": 48.8566, "lon": 2.3522, "existing": ADOBE},
]

LINKS = [
    {"name": "explicit_and_ambiguous", "media": [
        {"name": "photo.nef"}, {"name": "photo.jpg"},
        {"name": "edited.jpg", "xmp_state": {"derived_filePath": "photo.nef"}},
        {"name": "url.jpg", "xmp_state": {"derived_filePath": "file:///{dir}/PHOTO.NEF"}},
        {"name": "abs.jpg", "xmp_state": {"derived_filePath": "{dir}/sub/../photo.nef"}},
        {"name": "byid.jpg", "xmp_state": {"derived_documentID": "did-1"}},
        {"name": "byorig.jpg", "xmp_state": {"derived_documentID": "missing", "derived_originalDocumentID": "did-0"}},
        {"name": "other.dng", "xmp_state": {"document_id": "did-1", "original_document_id": "did-0"}},
        {"name": "other.cr2", "xmp_state": {"original_document_id": "did-0"}},
        {"name": "Other.JPG"},
        {"name": "photo.mp4", "duration": 3.0},
        {"name": "lonely.png", "derived_from_id": 1},
    ]},
    {"name": "second_raw_makes_stem_ambiguous", "media": [
        {"name": "photo.nef"}, {"name": "photo.jpg"}, {"name": "photo.arw"},
        {"name": "edited.jpg", "xmp_state": {"derived_filePath": "photo.nef"}},
        {"name": "spaced.jpg", "xmp_state": {"derived_filePath": "file://host/{dir}/my%20raw.nef?x#y"}},
        {"name": "my raw.nef"},
    ]},
]


def run_imports() -> list[dict]:
    from app.xmp import import_sidecar
    out = []
    for spec in IMPORTS:
        case = Case()
        media = case.media(**dict(spec["media"]))
        steps = []
        for i, step in enumerate(spec["steps"]):
            if not step.get("same"):
                case.write(step["file"], step["doc"], i)
            result = {"returned": None, "error": None}
            try:
                with case.session.begin_nested():
                    result["returned"] = import_sidecar(case.session, media)
            except Exception as error:  # noqa: BLE001
                result["error"] = type(error).__name__
                case.session.expire_all()
            case.session.commit()
            result["media"] = fields(media)
            steps.append(templated(result, case.folder))
        out.append({"name": spec["name"], "media": spec["media"], "steps": [
            {**s, **r} for s, r in zip(spec["steps"], steps)]})
        case.close()
    return out


def run_exports() -> list[dict]:
    import app.xmp as xmp
    from app.models import Person, PersonMediaLink
    from app.xmp import export_sidecar

    current = {}
    original_set = xmp._set

    def fixed_set(root, name, content, container="rdf:Bag"):
        # F100: a non-favorite keeps its rating
        if name == "xmp:Rating":
            m = current["media"]
            rating = m.rating if m.rating is not None else 0
            content = str(max(1, rating) if m.is_favorite else rating)
        return original_set(root, name, content, container)

    xmp._set = fixed_set
    out = []
    for spec in EXPORTS:
        case = Case(read_only=spec.get("read_only", False))
        media = case.media(**dict(spec["media"]))
        current["media"] = media
        for name in spec["people"]:
            person = Person(name=name, appearance_count=1)
            case.session.add(person)
            case.session.flush()
            case.session.add(PersonMediaLink(person_id=person.id, media_id=media.id))
        case.session.commit()
        existing = spec.get("existing_file", "photo.nef.xmp")
        if spec["existing"] is not None:
            case.write(existing, spec["existing"], 0)
        result = {"error": None, "path": None, "rewrites": []}
        for attempt in range(2):
            try:
                path = export_sidecar(case.session, media)
                case.session.commit()
                result["path"] = path.name
                result["rewrites"].append(path.stat().st_mtime_ns != BASE_MTIME_NS)
                if attempt == 0:
                    result["out"] = path.read_bytes().decode("utf-8")
                    result["xmp_state_keys"] = sorted((media.xmp_state or {}).keys())
                os.utime(path, ns=(BASE_MTIME_NS, BASE_MTIME_NS))
            except Exception as error:  # noqa: BLE001
                result["error"] = type(error).__name__
                break
        files = sorted(p.name for p in case.folder.iterdir())
        result["files"] = files
        if spec["existing"] is not None:
            result["existing_after"] = (case.folder / existing).read_bytes().decode("utf-8")
        out.append({**spec, **result})
        case.close()
    xmp._set = original_set
    return out


def run_gps() -> list[dict]:
    from app.media_files import update_exif_gps
    out = []
    for spec in GPS:
        case = Case()
        media = case.media()
        if spec["existing"] is not None:
            case.write("photo.nef.xmp", spec["existing"], 0)
        update_exif_gps(media.path, spec["lon"], spec["lat"])
        out.append({**spec, "out": (case.folder / "photo.nef.xmp").read_bytes().decode("utf-8"),
                    "original": (case.folder / "photo.nef").read_bytes().decode()})
        case.close()
    return out


def run_links() -> list[dict]:
    from app.models import Media
    from app.xmp import link_derivatives
    out = []
    for spec in LINKS:
        case = Case()
        rows = []
        for item in spec["media"]:
            path = case.folder / item["name"]
            state = item.get("xmp_state")
            if state is not None:
                state = {k: v.replace("{dir}", case.folder.as_posix() if v.startswith("file:") else str(case.folder))
                         for k, v in state.items()}
            media = Media(path=str(path), filename=item["name"], size=1, duration=item.get("duration"),
                          xmp_state=state, derived_from_id=item.get("derived_from_id"))
            case.session.add(media)
            rows.append(media)
        case.session.commit()
        link_derivatives(case.session)
        case.session.commit()
        out.append({**spec, "derived": [m.derived_from_id for m in rows], "ids": [m.id for m in rows]})
        case.close()
    return out


def main() -> None:
    root = isolate()
    import asyncio  # noqa: F401  (F79: before app)
    import xml.etree.ElementTree as ET
    import app.xmp as xmp
    assert_isolated(root)
    assert xmp.NS == NS

    roundtrip = []
    for doc in ROUNDTRIP:
        try:
            out = ET.tostring(ET.fromstring(doc.encode("utf-8")), encoding="utf-8", xml_declaration=True).decode("utf-8")
        except ET.ParseError:
            out = None
        roundtrip.append({"doc": doc, "out": out})

    with tempfile.TemporaryDirectory() as temp:
        def read_tree_ok(doc: str) -> str | None:
            path = Path(temp) / "t.xmp"
            path.write_bytes(doc.encode("utf-8"))
            try:
                xmp.read_tree(path)
                return None
            except Exception as error:  # noqa: BLE001
                return type(error).__name__

        read_tree = [{"doc": d, "error": read_tree_ok(d)} for d in
                     [*VALUE_DOCS.values(), "not XML", "<x/>", "<!DOCTYPE x><x/>", "<x><!ENTITY/></x>",
                      '<rdf:Description xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"/>',
                      '<x><rdf:Description xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"/></x>']]
        values = []
        for key, doc in VALUE_DOCS.items():
            path = Path(temp) / "v.xmp"
            path.write_bytes(doc.encode("utf-8"))
            tree = xmp.read_tree(path)
            for name in VALUE_NAMES:
                values.append({"doc": key, "name": name, "values": xmp.values(tree, name)})

    coordinates = []
    for text, latitude in COORDINATES:
        try:
            value = xmp.coordinate(text, latitude)
        except ValueError:
            value = None
        coordinates.append({"text": text, "latitude": latitude, "value": value})

    data = {
        "docs": VALUE_DOCS, "roundtrip": roundtrip, "read_tree": read_tree, "values": values,
        "coordinate": coordinates, "import": run_imports(), "export": run_exports(),
        "gps_sidecar": run_gps(), "link": run_links(), "base_mtime_ns": BASE_MTIME_NS,
    }
    OUT.mkdir(parents=True, exist_ok=True)
    with open(OUT / "xmp.json", "w", encoding="utf-8", newline="") as stream:
        json.dump(data, stream, ensure_ascii=False, indent=1)
    print(f"wrote {OUT / 'xmp.json'}: {len(roundtrip)} roundtrips, {len(values)} values, "
          f"{len(coordinates)} coordinates, {len(data['import'])} import / {len(data['export'])} export / "
          f"{len(data['gps_sidecar'])} gps / {len(data['link'])} link cases")


if __name__ == "__main__":
    main()
