"""Validate offline UI catalogs and source keys (Python standard library only)."""
import json
import re
from pathlib import Path

WEB = Path(__file__).resolve().parents[1] / "rust/crates/omoide-web"


def check() -> None:
    catalogs = {}
    for language in ("de", "ja", "es"):
        def unique_pairs(pairs):
            result = {}
            for key, value in pairs:
                assert key not in result, f"{language}: duplicate key {key!r}"
                result[key] = value
            return result

        catalogs[language] = json.loads(
            (WEB / f"locales/{language}.json").read_text(encoding="utf-8"),
            object_pairs_hook=unique_pairs,
        )
    reference = set(catalogs["de"])
    for language, catalog in catalogs.items():
        assert set(catalog) == reference, f"{language}: catalog keys differ"
        for key, value in catalog.items():
            assert isinstance(value, str) and value.strip(), f"{language}: empty {key!r}"
            assert sorted(re.findall(r"\{[^{}]+\}", key)) == sorted(
                re.findall(r"\{[^{}]+\}", value)
            ), f"{language}: placeholders differ for {key!r}"

    used = set()
    literal = r'"(?:\\.|[^"\\])*"'
    for path in (WEB / "src").rglob("*.rs"):
        source = path.read_text(encoding="utf-8").split("#[cfg(test)]")[0]
        for match in re.finditer(r'i18n::(?:t|tr|text)\(\s*(' + literal + ')', source):
            used.add(json.loads(match[1]))
        for table in re.finditer(r'const (?:LIBRARY_SORTS|SORTS|ACTIONS)\b[^=]*=([\s\S]*?);', source):
            for pair in re.finditer(r'\(' + literal + r',\s*(' + literal + r')\)', table[1]):
                used.add(json.loads(pair[1]))
    for field in json.loads((WEB / "src/settings/fields.json").read_text(encoding="utf-8")):
        used.add(field["label"])
        if field["help"]:
            used.add(field["help"])
        used.update(option["label"] for option in field["options"])
    missing = used - reference
    assert not missing, f"Missing translations: {sorted(missing)}"
    print(f"Validated {len(reference)} keys in German, Japanese and Spanish; {len(used)} source keys checked.")


if __name__ == "__main__":
    check()
