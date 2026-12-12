"""Generate the `omoide-types` DTOs from docs/rust-port/openapi.json (P1-3).

Writes:
  rust/crates/omoide-types/src/generated.rs          structs/enums for every
      component schema except the settings models (those are re-exported from
      omoide-config, which owns their validation)
  rust/crates/omoide-types/tests/support/generated_dispatch.rs   "METHOD /template" ->
      response type, used by the round-trip test over the recorded responses

openapi.json must be exported in declaration order (export_openapi.py no
longer sorts keys): struct field order is the JSON key order FastAPI emits.

    uv run python scripts/rust_port/gen_types.py   (no `app` import; safe)
"""

from __future__ import annotations

import json
import re
import subprocess
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
OPENAPI = REPO / "docs" / "rust-port" / "openapi.json"
CRATE = REPO / "rust" / "crates" / "omoide-types"
OUT = CRATE / "src" / "generated.rs"
DISPATCH = CRATE / "tests" / "support" / "generated_dispatch.rs"

# Settings models: owned by omoide-config (lax validation, presets, paths).
SETTINGS = {
    "AISettings-Input": "AiSettings",
    "AISettings-Output": "AiSettings",
    "AppSettings-Input": "AppSettings",
    "AppSettings-Output": "AppSettings",
    "GeneralSettings-Input": "GeneralSettings",
    "GeneralSettings-Output": "GeneralSettings",
    "ScanSettings": "ScanSettings",
    "TaggingSettings": "TaggingSettings",
    "FaceRecognitionSettings": "FaceRecognitionSettings",
    "DuplicateSettings": "DuplicateSettings",
    "EventSettings": "EventSettings",
    "VideoSettings": "VideoSettings",
    "ContentProcessorSettings": "ContentProcessorSettings",
    "ClipModel": "ClipModel",
    "FaceClusteringPreset": "FaceClusteringPreset",
    "FaceDetectionModel": "FaceDetectionModel",
    "DuplicateHandlingRule": "DuplicateHandlingRule",
    "DuplicateKeepRule": "DuplicateKeepRule",
    "HomeWidgetSetting": "HomeWidgetSetting",
    "MediaDirectory": "MediaDirectory",
}

RENAME = {
    "Body_add_media_appearance_api_person__person_id__media_post": "AddMediaAppearanceBody",
    "Body_create_person_from_faces_api_faces_create_person_post": "CreatePersonFromFacesBody",
    "Body_create_tag_api_tags__post": "CreateTagBody",
    "Body_detach_faces_api_faces_detach_post": "DetachFacesBody",
    "Body_search_by_image_api_search_by_image_post": "SearchByImageBody",
    "HTTPValidationError": "HttpValidationError",
    "ValidationError": "RequestValidationError",
    "Status": "TaskStatus",
}

# Inline string enums, named by their value set.
ENUM_NAMES = {
    ("DELETE_FILES", "DELETE_RECORDS", "BLACKLIST_RECORDS"): "ResolveAction",
    ("DELETE_FILES", "DELETE_RECORDS", "BLACKLIST_RECORDS", "MARK_NOT_DUPLICATE"): "DuplicateResolveAction",
    ("keep_original", "replace_original"): "ConversionMode",
    ("image", "video"): "MediaKind",
    ("writable", "blocked", "mixed"): "WriteStatus",
    ("copy", "move"): "ExportMode",
}

# Serialization order where it differs from the schema's property order:
# pydantic-core's error dicts put `type` first; FastAPI documents loc/msg/type.
FIELD_ORDER = {"ValidationError": ["type", "loc", "msg", "input", "ctx"]}

# SQLModel classes whose instances FastAPI serializes in `__dict__` order (the
# order SQLAlchemy loaded/refreshed the attributes, or the kwargs order of
# `ProcessingTaskRead(**base)`), not declaration order. The round-trip test
# compares their key *sets* only (PLAN.md §16 F35).
ORDER_FREE = ["Media", "Face", "Person", "Tag", "ProcessingTask", "ProcessingTaskRead", "TimelineEvent"]

# anyOf unions (untagged enums; variant order = pydantic's try order).
UNION_NAMES = {
    ("String", "i64"): "LocItem",
    ("TimelineMediaItem", "TimelineEventItem"): "TimelineItem",
    ("SaveSettingsRequest", "AppSettings"): "SaveSettingsPayload",
}

# Keys present only sometimes (pydantic adds `ctx` for some error types).
OMIT_WHEN_ABSENT = {
    ("ValidationError", "ctx"),
    ("ProcessingTaskRead", "processor_name"),
    ("ProcessingTaskRead", "force"),
}

RUST_KEYWORDS = {"type", "match", "ref", "mod", "move", "self", "use", "where", "loop", "box", "final"}


def is_cursor_page(s: dict) -> bool:
    props = s.get("properties", {})
    return (
        set(props) == {"items", "next_cursor"}
        and set(s.get("required", [])) == {"items", "next_cursor"}
        and "$ref" in props["items"].get("items", {})
    )


class Gen:
    def __init__(self, spec: dict):
        self.spec = spec
        self.schemas: dict = spec["components"]["schemas"]
        self.enums: dict[tuple, str] = {}  # inline enum values -> name
        self.consts: dict[str, str] = {}  # const value -> name
        self.unions: dict[str, list[str]] = {}  # name -> variant types
        self.defaults: dict[str, tuple[str, str]] = {}  # fn name -> (type, expr)
        self.out: list[str] = []

    # -- names -------------------------------------------------------------
    def ref_name(self, ref: str) -> str:
        name = ref.rsplit("/", 1)[-1]
        if name in SETTINGS:
            return SETTINGS[name]
        s = self.schemas[name]
        if is_cursor_page(s):
            return f"CursorPage<{self.ref_name(s['properties']['items']['items']['$ref'])}>"
        return RENAME.get(name, name)

    def enum_name(self, values: tuple, owner: str, field: str) -> str:
        if values not in self.enums:
            self.enums[values] = ENUM_NAMES.get(values) or f"{owner}{camel(field)}"
        return self.enums[values]

    # -- types -------------------------------------------------------------
    def rust_type(self, s: dict, owner: str, field: str) -> str:
        if "$ref" in s:
            return self.ref_name(s["$ref"])
        if "anyOf" in s:
            variants = [v for v in s["anyOf"] if v.get("type") != "null"]
            nullable = len(variants) < len(s["anyOf"])
            if len(variants) == 1:
                inner = self.rust_type(variants[0], owner, field)
            else:
                inner = self.union(variants, owner, field)
            return f"Option<{inner}>" if nullable else inner
        if "const" in s:
            return self.const(s["const"])
        t = s.get("type")
        if t == "string":
            if "enum" in s:
                return self.enum_name(tuple(s["enum"]), owner, field)
            fmt = s.get("format")
            if fmt == "date-time":
                return "PyDateTime"
            if fmt == "date":
                return "NaiveDate"
            return "String"
        if t == "integer":
            return "i64"
        if t == "number":
            return "f64"
        if t == "boolean":
            return "bool"
        if t == "array":
            return f"Vec<{self.rust_type(s.get('items', {}), owner, field)}>"
        if t == "object" and isinstance(s.get("additionalProperties"), dict):
            return f"IndexMap<String, {self.rust_type(s['additionalProperties'], owner, field)}>"
        return "Value"  # bare object / any

    def union(self, variants: list[dict], owner: str, field: str) -> str:
        types = [self.rust_type(v, owner, field) for v in variants]
        name = UNION_NAMES.get(tuple(types)) or f"{owner}{camel(field)}Item"
        self.unions[name] = types
        return name

    def const(self, value: str) -> str:
        name = self.consts.setdefault(value, f"Const{camel(value)}")
        return name

    # -- defaults ----------------------------------------------------------
    def default_attr(self, ty: str, default) -> str | None:
        """`#[serde(default…)]` for a non-required field, None = required."""
        if ty.startswith("Option<") and default is None:
            return "#[serde(default)]"
        if default in (False, 0, "", []) and not isinstance(default, float) and (
            ty in ("bool", "i64", "String") or ty.startswith("Vec<")
        ):
            return "#[serde(default)]"
        expr = None
        if isinstance(default, bool):
            expr = "true" if default else "false"
        elif isinstance(default, int) and ty == "i64":
            expr = str(default)
        elif isinstance(default, (int, float)) and ty == "f64":
            expr = repr(float(default))
        elif isinstance(default, str) and ty == "String":
            expr = f"{json.dumps(default)}.to_owned()"
        elif isinstance(default, str) and ty in self.enums.values():
            expr = f"{ty}::{camel(default)}"
        elif isinstance(default, str) and ty in self.consts.values():
            expr = f"{ty}::{camel(default)}"
        elif isinstance(default, int) and ty == "Option<i64>":
            expr = f"Some({default})"
        elif isinstance(default, (int, float)) and ty == "Option<f64>":
            expr = f"Some({float(default)!r})"
        if expr is None:
            raise SystemExit(f"unsupported default {default!r} for {ty}")
        fn = f"d_{len(self.defaults)}"
        self.defaults[fn] = (ty, expr)
        return f'#[serde(default = "defaults::{fn}")]'

    # -- emit --------------------------------------------------------------
    def struct(self, name: str, s: dict) -> str:
        rname = RENAME.get(name, name)
        lines = doc(s.get("description"), "")
        lines.append("#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]")
        lines.append(f"pub struct {rname} {{")
        required = set(s.get("required", []))
        props = s.get("properties", {})
        if name in FIELD_ORDER:
            assert set(FIELD_ORDER[name]) == set(props), name
            props = {k: props[k] for k in FIELD_ORDER[name]}
        for field, fs in props.items():
            ty = self.rust_type(fs, rname, field)
            lines += doc(fs.get("description"), "    ")
            if (name, field) in OMIT_WHEN_ABSENT:
                ty = f"Option<{ty}>"
                lines.append('    #[serde(default, skip_serializing_if = "Option::is_none")]')
            elif field not in required:
                if "default" in fs:
                    lines.append("    " + self.default_attr(ty, fs["default"]))
                elif ty.startswith("Option<"):
                    lines.append("    #[serde(default)]")
                # else: default_factory / non-JSON default; required here.
            ident = field
            if ident in RUST_KEYWORDS:
                ident = f"r#{ident}"
            elif not re.fullmatch(r"[a-z_][a-z0-9_]*", ident):
                lines.append(f'    #[serde(rename = "{field}")]')
                ident = re.sub(r"[^a-z0-9_]", "_", ident.lower())
            lines.append(f"    pub {ident}: {ty},")
        lines.append("}")
        return "\n".join(lines)

    def top_enum(self, name: str, s: dict) -> str:
        lines = doc(s.get("description"), "")
        lines.append(enum_src(RENAME.get(name, name), s["enum"]))
        return "\n".join(lines)

    def generate(self) -> str:
        items = []
        for name, s in self.schemas.items():
            if name in SETTINGS or is_cursor_page(s):
                continue
            if s.get("type") == "string" and "enum" in s:
                items.append(self.top_enum(name, s))
            elif s.get("type") == "object":
                items.append(self.struct(name, s))
            else:
                raise SystemExit(f"unhandled schema {name}")
        extra = []
        for values, ename in sorted(self.enums.items(), key=lambda kv: kv[1]):
            extra.append(enum_src(ename, list(values)))
        for value, cname in sorted(self.consts.items(), key=lambda kv: kv[1]):
            extra.append(f"/// The constant discriminator `\"{value}\"`.\n" + enum_src(cname, [value], default=True))
        for uname, types in sorted(self.unions.items()):
            variants = "\n".join(f"    {variant_name(t)}({t})," for t in types)
            extra.append(
                "#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]\n"
                f"#[serde(untagged)]\npub enum {uname} {{\n{variants}\n}}"
            )
        defaults = "\n".join(
            f"    pub fn {fn}() -> {ty} {{\n        {expr}\n    }}" for fn, (ty, expr) in self.defaults.items()
        )
        header = (
            "// @generated by scripts/rust_port/gen_types.py from docs/rust-port/openapi.json.\n"
            "// Do not edit by hand: change the generator (or the Python schema) and re-run it.\n"
            "//! Component schemas of the FastAPI contract (PLAN.md task P1-3).\n\n"
            "#![allow(clippy::doc_markdown, clippy::large_enum_variant)]\n\n"
        )
        body = "\n\n".join(items + extra)
        uses = [
            ("NaiveDate", "use chrono::NaiveDate;"),
            ("IndexMap<", "use indexmap::IndexMap;"),
            ("", "use serde::{Deserialize, Serialize};"),
            ("Value", "use serde_json::Value;"),
            ("PyDateTime", "use crate::PyDateTime;"),
            ("CursorPage<", "use crate::CursorPage;"),
        ]
        header += "".join(f"{u}\n" for key, u in uses if key in body)
        if any(re.search(rf"\b{t}\b", body) for t in set(SETTINGS.values())):
            header += "use crate::settings::*;\n"
        return f"{header}\n{body}\n\nmod defaults {{\n    #[allow(unused_imports)]\n    use super::*;\n\n{defaults}\n}}\n"

    def dispatch(self) -> str:
        arms = []
        for path, ops in self.spec["paths"].items():
            for method, op in ops.items():
                for code, resp in op.get("responses", {}).items():
                    if not code.startswith("2"):
                        continue
                    sch = resp.get("content", {}).get("application/json", {}).get("schema")
                    if not sch:
                        continue
                    ty = self.rust_type(sch, "", "")
                    arms.append(f'        "{method.upper()} {path}" => Some(check::<{ty}>(json)),')
        req_arms = []
        for path, ops in self.spec["paths"].items():
            for method, op in ops.items():
                body = op.get("requestBody", {}).get("content", {}).get("application/json", {})
                if "schema" in body:
                    ty = self.rust_type(body["schema"], "", "")
                    req_arms.append(f'        "{method.upper()} {path}" => Some(check_request::<{ty}>(json)),')
        keysets = []
        for name in ORDER_FREE:
            keys = ", ".join(json.dumps(k) for k in sorted(self.schemas[name]["properties"]))
            keysets.append(f"    &[{keys}], // {name}")
        return (
            "// @generated by scripts/rust_port/gen_types.py from docs/rust-port/openapi.json.\n"
            "//! Response type of every operation with a typed 2xx response, and the\n"
            "//! JSON request body type of every operation that takes one.\n\n"
            "use omoide_types::*;\nuse serde_json::Value;\n\nuse super::{check, check_request};\n\n"
            "/// `None` = the operation has no response schema in openapi.json.\n"
            "pub fn typed_response(op: &str, json: &Value) -> Option<Result<Value, String>> {\n"
            "    match op {\n" + "\n".join(arms) + "\n        _ => None,\n    }\n}\n\n"
            "/// `None` = the operation takes no JSON body.\n"
            "pub fn typed_request(op: &str, json: &Value) -> Option<Result<Value, String>> {\n"
            "    match op {\n" + "\n".join(req_arms) + "\n        _ => None,\n    }\n}\n\n"
            "/// Sorted key sets of the SQLModel rows serialized in `__dict__` order.\n"
            "pub const ORDER_FREE_KEYSETS: &[&[&str]] = &[\n" + "\n".join(keysets) + "\n];\n"
        )


def variant_name(ty: str) -> str:
    return {"String": "Str", "i64": "Int"}.get(ty, re.sub(r"\W", "", ty))


def camel(s: str) -> str:
    parts = re.split(r"[^0-9A-Za-z]+", s)
    out = "".join(p[:1].upper() + p[1:].lower() if p.isupper() else p[:1].upper() + p[1:] for p in parts if p)
    return out if not out[:1].isdigit() else f"V{out}"


def enum_src(name: str, values: list[str], default: bool = False) -> str:
    derives = "Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize"
    if default:
        derives += ", Default"
    lines = [f"#[derive({derives})]", f"pub enum {name} {{"]
    for i, v in enumerate(values):
        if default and i == 0:
            lines.append("    #[default]")
        lines.append(f'    #[serde(rename = "{v}")]')
        lines.append(f"    {camel(v)},")
    lines.append("}")
    return "\n".join(lines)


def doc(text: str | None, indent: str) -> list[str]:
    if not text:
        return []
    return [f"{indent}/// {line}".rstrip() for line in text.strip().splitlines()]


def main() -> int:
    spec = json.loads(OPENAPI.read_text(encoding="utf-8"))
    gen = Gen(spec)
    dispatch = gen.dispatch()  # first: registers the request-body unions
    # Additive Rust task lifecycle extension. Keep the frozen Python OpenAPI
    # and its round-trip key sets unchanged; absent metadata stays omitted.
    gen.schemas["Status"]["enum"].extend(["pausing", "paused"])
    for name, kind in (("processor_name", "string"), ("force", "boolean")):
        gen.schemas["ProcessingTaskRead"]["properties"][name] = {"type": kind}
    src = gen.generate()
    OUT.write_text(src, encoding="utf-8", newline="\n")
    DISPATCH.parent.mkdir(parents=True, exist_ok=True)
    DISPATCH.write_text(dispatch, encoding="utf-8", newline="\n")
    # rustfmt (ships with the toolchain) so `cargo fmt --check` stays green.
    subprocess.run(["rustfmt", "--edition", "2024", str(OUT), str(DISPATCH)], check=True)
    print(f"Wrote {OUT.relative_to(REPO)} and {DISPATCH.relative_to(REPO)}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
