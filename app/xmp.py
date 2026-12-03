"""Standard XMP interchange. Originals are never opened for writing here."""
from __future__ import annotations

import math
import os
import tempfile
import xml.etree.ElementTree as ET
from pathlib import Path

from sqlmodel import select

from app.models import ExifData, Face, Media, Person, PersonMediaLink, Tag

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
for prefix, uri in NS.items():
    ET.register_namespace(prefix, uri)


def q(name: str) -> str:
    prefix, local = name.split(":", 1)
    return f"{{{NS[prefix]}}}{local}"


def sidecar_path(path: str | Path) -> Path:
    """Prefer <photo>.xmp; also accept the common <stem>.xmp convention."""
    path = Path(path)
    appended = Path(str(path) + ".xmp")
    return appended if appended.exists() or not path.with_suffix(".xmp").exists() else path.with_suffix(".xmp")


def read_tree(path: Path) -> ET.Element:
    data = path.read_bytes()
    if len(data) > 16 * 1024 * 1024 or b"<!DOCTYPE" in data.upper() or b"<!ENTITY" in data.upper():
        raise ValueError("Unsupported or oversized XMP document")
    root = ET.fromstring(data)
    if root.find(".//rdf:Description", NS) is None:
        raise ValueError("XMP has no RDF description")
    return root


def values(root: ET.Element, name: str) -> list[str]:
    result = []
    for desc in root.iter(q("rdf:Description")):
        if q(name) in desc.attrib:
            result.append(desc.attrib[q(name)])
        for node in desc.findall(q(name)):
            items = node.findall(".//rdf:li", NS)
            if items or any(node.find(q(kind)) is not None for kind in ("rdf:Bag", "rdf:Seq", "rdf:Alt")):
                # Prefer the default language for titles/descriptions.
                if name in ("dc:title", "dc:description"):
                    items = sorted(items, key=lambda n: n.get("{http://www.w3.org/XML/1998/namespace}lang") != "x-default")[:1]
                result.extend(n.text or "" for n in items)
            else:
                result.append(node.text or "")
    return result


def coordinate(value: str, latitude: bool) -> float:
    value = value.strip().upper()
    direction = value[-1:] if value[-1:] in "NSEW" else ""
    if direction:
        if direction not in ("NS" if latitude else "EW"):
            raise ValueError("Invalid GPS direction")
        value = value[:-1]
    parts = [float(p.strip()) for p in value.split(",")]
    if not 1 <= len(parts) <= 3 or any(not 0 <= p < 60 for p in parts[1:]):
        raise ValueError("Invalid GPS coordinate")
    number = abs(parts[0]) + sum(p / (60 ** i) for i, p in enumerate(parts[1:], 1))
    if direction in ("S", "W") or (not direction and parts[0] < 0):
        number = -number
    if not math.isfinite(number) or abs(number) > (90 if latitude else 180):
        raise ValueError("GPS coordinate out of range")
    return number


def import_sidecar(session, media: Media) -> bool:
    path = sidecar_path(media.path)
    if not path.is_file():
        return False
    stamp = str(path.stat().st_mtime_ns)
    previous = media.xmp_state or {}
    if previous.get("stamp") == stamp and previous.get("path") == str(path):
        return False
    root = read_tree(path)
    state = {"stamp": stamp, "path": str(path)}
    for name, key in (("xmpMM:DocumentID", "document_id"), ("xmpMM:OriginalDocumentID", "original_document_id")):
        found = values(root, name)
        if found:
            state[key] = found[0]
    derived = root.find(".//xmpMM:DerivedFrom", NS)
    if derived is not None:
        for key in ("filePath", "documentID", "originalDocumentID"):
            found = derived.get(q("stRef:" + key)) or derived.findtext("stRef:" + key, namespaces=NS)
            nested = derived.find("rdf:Description", NS)
            if not found and nested is not None:
                found = nested.get(q("stRef:" + key)) or nested.findtext("stRef:" + key, namespaces=NS)
            if found:
                state["derived_" + key] = found
    for name, attr in (("xmp:Label", "label"), ("dc:title", "title"), ("dc:description", "description")):
        found = values(root, name)
        if found or attr in previous:
            setattr(media, attr, found[0] if found else None)
            state[attr] = True
    rating = values(root, "xmp:Rating")
    if rating:
        number = int(rating[0])
        if not -1 <= number <= 5:
            raise ValueError("XMP rating out of range")
        media.rating = number
        media.is_favorite = number >= 1
    elif previous.get("rating"):
        media.rating = None
        media.is_favorite = False
    state["rating"] = bool(rating)

    keywords = set(values(root, "dc:subject") + values(root, "lr:hierarchicalSubject")) - {""}
    # Remove only tags introduced by the previous sidecar import.
    old_owned = set(previous.get("owned_tags", []))
    media.tags = [t for t in media.tags if t.name not in old_owned or t.name in keywords]
    local = {t.name for t in media.tags} - old_owned
    for name in sorted(keywords - {t.name for t in media.tags}):
        tag = session.exec(select(Tag).where(Tag.name == name)).first()
        if tag is None:
            tag = Tag(name=name)
            session.add(tag)
        media.tags.append(tag)
    state["owned_tags"] = sorted(keywords - local)

    lat, lon = values(root, "exif:GPSLatitude"), values(root, "exif:GPSLongitude")
    if lat and lon:
        latitude, longitude = coordinate(lat[0], True), coordinate(lon[0], False)
        exif = media.exif
        if exif is None:
            exif = ExifData(media_id=media.id, extracted=False)
            media.exif = exif
        if (exif.lat, exif.lon) != (latitude, longitude):
            exif.city = exif.country = None
        exif.lat, exif.lon = latitude, longitude
        exif.location_set_manually = True  # preserve through EXIF reprocessing
        state["gps"] = [latitude, longitude]
    elif previous.get("gps") and media.exif:
        exif = media.exif
        if [exif.lat, exif.lon] == previous["gps"]:
            exif.lat = exif.lon = exif.city = exif.country = None
            exif.location_set_manually = False
    for name, attr in (("photoshop:City", "city"), ("photoshop:Country", "country")):
        found = values(root, name)
        if found:
            if media.exif is None:
                media.exif = ExifData(media_id=media.id, extracted=False)
            setattr(media.exif, attr, found[0])
    media.xmp_state = state
    session.add(media)
    return True


def _set(root: ET.Element, name: str, content: str | list[str] | None, container="rdf:Bag"):
    descriptions = list(root.iter(q("rdf:Description")))
    for desc in descriptions:
        desc.attrib.pop(q(name), None)
        for node in desc.findall(q(name)):
            desc.remove(node)
    if content is None:
        return
    node = ET.SubElement(descriptions[0], q(name))
    if isinstance(content, list):
        bag = ET.SubElement(node, q(container))
        for value in content:
            item = ET.SubElement(bag, q("rdf:li"))
            item.text = value
            if container == "rdf:Alt":
                item.set("{http://www.w3.org/XML/1998/namespace}lang", "x-default")
    else:
        node.text = content


def export_sidecar(session, media: Media) -> Path:
    from app.config import settings

    path = sidecar_path(media.path)
    settings.general.ensure_media_path_writable(Path(media.path))
    settings.general.ensure_media_path_writable(path)
    if path.exists():
        root = read_tree(path)  # never overwrite an unreadable/malformed sidecar
    else:
        root = ET.Element(q("x:xmpmeta"))
        rdf = ET.SubElement(root, q("rdf:RDF"))
        ET.SubElement(rdf, q("rdf:Description"), {q("rdf:about"): ""})
    names = set(session.exec(select(Person.name).join(Face, Face.person_id == Person.id).where(Face.media_id == media.id)).all())
    names.update(session.exec(select(Person.name).join(PersonMediaLink, PersonMediaLink.person_id == Person.id).where(PersonMediaLink.media_id == media.id)).all())
    names = sorted(n for n in names if n and n.strip())
    keywords = {t.name for t in media.tags}
    _set(root, "dc:subject", sorted(keywords | set(names)))
    _set(root, "lr:hierarchicalSubject", sorted({t for t in keywords if "|" in t} | {f"People|{n}" for n in names}))
    _set(root, "Iptc4xmpExt:PersonInImage", names)
    rating = media.rating if media.rating is not None else 0
    _set(root, "xmp:Rating", str(max(1, rating) if media.is_favorite else min(0, rating)))
    _set(root, "xmp:Label", media.label)
    for name, attr in (("dc:title", "title"), ("dc:description", "description")):
        text = getattr(media, attr)
        if text is not None:
            _set(root, name, [text], "rdf:Alt")
    if media.exif:
        exif = media.exif
        for name, value, positive, negative in (("exif:GPSLatitude", exif.lat, "N", "S"), ("exif:GPSLongitude", exif.lon, "E", "W")):
            if value is not None:
                degrees = int(abs(value))
                _set(root, name, f"{degrees},{(abs(value)-degrees)*60:.10f}{positive if value >= 0 else negative}")
        _set(root, "photoshop:City", exif.city)
        _set(root, "photoshop:Country", exif.country)
        _set(root, "Iptc4xmpCore:Location", exif.city)
    data = ET.tostring(root, encoding="utf-8", xml_declaration=True)
    if path.exists() and path.read_bytes() == data:
        return path
    atomic_write(path, data)
    # Do not reimport our own exported people keywords as local tags.
    media.xmp_state = {**(media.xmp_state or {}), "stamp": str(path.stat().st_mtime_ns), "path": str(path)}
    session.add(media)
    return path


def atomic_write(path: Path, data: bytes):
    temporary = None
    try:
        with tempfile.NamedTemporaryFile(dir=path.parent, suffix=".xmp.tmp", delete=False) as stream:
            temporary = stream.name
            stream.write(data)
        os.replace(temporary, path)
    finally:
        if temporary and os.path.exists(temporary):
            os.unlink(temporary)


def sync_sidecar(session, media: Media):
    """Automatic writes are opt-in; import always happens during scans."""
    from app.config import settings
    if settings.general.write_xmp_sidecars:
        export_sidecar(session, media)


def link_derivatives(session):
    """Only link an unambiguous RAW; never guess between multiple originals."""
    from urllib.parse import unquote, urlparse
    from app.raw import RAW_SUFFIXES

    items = session.exec(select(Media)).all()
    raws = [m for m in items if Path(m.path).suffix.lower() in RAW_SUFFIXES]
    by_stem, by_path, by_id = {}, {}, {}
    def path_key(path):
        return os.path.normcase(os.path.abspath(path))
    for media in raws:
        path = Path(media.path)
        by_path[path_key(path)] = media
        by_stem.setdefault((path_key(path.parent), path.stem.casefold()), []).append(media)
        state = media.xmp_state or {}
        for key in ("document_id", "original_document_id"):
            if state.get(key):
                by_id.setdefault(state[key], []).append(media)
    for media in items:
        if Path(media.path).suffix.lower() in RAW_SUFFIXES or media.duration is not None:
            continue
        state = media.xmp_state or {}
        candidates = []
        source = state.get("derived_filePath")
        if source:
            parsed = urlparse(source)
            source = unquote(parsed.path) if parsed.scheme == "file" else source
            if os.name == "nt" and source.startswith("/") and len(source) > 2 and source[2] == ":":
                source = source[1:]
            path = Path(source)
            if not path.is_absolute():
                path = Path(media.path).parent / path
            candidate = by_path.get(path_key(path))
            if candidate:
                candidates = [candidate]
        for key in ("derived_documentID", "derived_originalDocumentID"):
            if not candidates:
                candidates = by_id.get(state.get(key), [])
        if not candidates:
            path = Path(media.path)
            candidates = by_stem.get((path_key(path.parent), path.stem.casefold()), [])
        ids = {m.id for m in candidates}
        source_id = next(iter(ids)) if len(ids) == 1 else None
        if media.derived_from_id != source_id:
            media.derived_from_id = source_id
            session.add(media)
        if source_id is not None:
            from sqlalchemy import delete
            from app.models import DuplicateMedia
            session.exec(delete(DuplicateMedia).where(DuplicateMedia.media_id == media.id))
