"""Reference fixtures for the Rust ``omoide-config`` crate (plan task P1-2).

Runs the real Python settings code (``AppSettings.model_validate``, env
overrides, ``_sanitize_for_save``, ``_coerce_env_value``) on a list of YAML
inputs and records what it produces, in an isolated throwaway config dir.

Outputs:
  rust/crates/omoide-config/tests/data/config_cases.json   synthetic cases (committed;
                                                            no personal data)
  docs/rust-port/fixtures/config/real_configs.json          copies of the real dev profile
                                                            config.yaml (gitignored)

    uv run python -W ignore scripts/rust_port/dump_config_fixtures.py
"""

from __future__ import annotations

import json
import math
import os
import sys
from contextlib import contextmanager
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _isolate import REPO_ROOT, isolate, real_config_dir  # noqa: E402

CASES_OUT = REPO_ROOT / "rust" / "crates" / "omoide-config" / "tests" / "data" / "config_cases.json"
REAL_OUT = REPO_ROOT / "docs" / "rust-port" / "fixtures" / "config" / "real_configs.json"

# (name, yaml text, env overrides)
# Keep the reference results as recorded. Rust's intentional differences for
# media_dirs_variants, env_overrides and fresh profile seeding are asserted in
# omoide-config/tests/python_parity.rs.
CASES: list[tuple[str, str, dict[str, str]]] = [
    ("empty", "", {}),
    ("null_document", "null\n", {}),
    ("preset_loose_overrides_explicit", "face_recognition:\n  preset: loose\n  cw_threshold: 0.99\n  cluster_batch_size: 7\n", {}),
    ("preset_strict", "face_recognition:\n  preset: strict\n", {}),
    ("preset_normal", "face_recognition:\n  preset: normal\n", {}),
    ("preset_custom_explicit", "face_recognition:\n  preset: custom\n  cw_threshold: 0.99\n", {}),
    ("preset_missing_inferred_custom", "face_recognition:\n  cw_threshold: 0.99\n", {}),
    (
        "preset_missing_inferred_strict",
        "face_recognition:\n"
        "  face_recognition_min_confidence: 0.6\n  existing_person_cosine_threshold: 0.68\n"
        "  existing_person_min_cosine_margin: 0.07\n  rerun_face_iou_dedupe_threshold: 0.7\n"
        "  face_recognition_min_face_pixels: 1600\n  person_min_face_count: 3\n"
        "  person_min_media_count: 2\n  person_merge_search_k: 30\n"
        "  person_cluster_max_l2_radius: 0.95\n  person_merge_percent_similarity: 78\n"
        "  cluster_batch_size: 15000\n  cluster_seed_min_det_score: 0.65\n"
        "  cluster_seed_min_frontality: 0.35\n  person_matching_max_prototypes: 3\n"
        "  hdbscan_min_cluster_size: 6\n  hdbscan_min_samples: 12\n"
        "  hdbscan_cluster_selection_method: eom\n  hdbscan_cluster_selection_epsilon: 0.07000001\n"
        "  hdbscan_min_membership_probability: 0.4\n  cw_threshold: 0.7\n  cw_k_neighbors: 10\n"
        "  cw_iterations: 20\n  cw_min_member_similarity: 0.55\n",
        {},
    ),
    ("preset_invalid", "face_recognition:\n  preset: ultra\n", {}),
    ("clip_case_insensitive", "ai:\n  clip_model: VIT-B-32\n", {}),
    ("clip_large", "ai:\n  clip_model: xlm-roberta-large-ViT-H-14\n", {}),
    ("clip_convnext_fallback", "ai:\n  clip_model: convnext_base_w\n", {}),
    ("clip_unknown", "ai:\n  clip_model: RN50\n", {}),
    (
        "media_dirs_variants",
        "general:\n  media_dirs:\n"
        "  - C:/a\n"
        "  - dir: C:/b\n    read_only: 'false'\n"
        "  - value: /c\n    read_only: 1\n"
        "  - path: ''\n    dir: /d\n    read_only: 0\n"
        "  - read_only: true\n"
        "  - 5\n"
        "  - path: /e\n    read_only: []\n",
        {},
    ),
    ("media_dirs_null", "general:\n  media_dirs: null\n", {}),
    ("media_dirs_not_list", "general:\n  media_dirs: C:/a\n", {}),
    (
        "lax_scalars",
        "general:\n  port: '9000'\n  enable_people: 'yes'\n  meme_mode: 'ON'\n"
        "  update_check_timeout_seconds: 3\n"
        "scan:\n  scan_interval_minutes: 15.0\n  auto_rotate: 'off'\n  auto_scan: 1\n"
        "  file_settle_seconds: ' 30 '\n"
        "events:\n  event_gap_hours: 7\n  event_min_media: '4'\n"
        "tagging:\n  similarity_threshold: '0.3'\n"
        "processors:\n  prefer_gpu: 0\n  media_batch_size: 1000.0\n"
        "  blur_processor_active: 0.0\n",
        {},
    ),
    ("yaml11_bools", "general:\n  enable_people: no\n  meme_mode: on\nscan:\n  auto_scan: yes\n  auto_rotate: off\n", {}),
    ("int_from_fractional_float", "scan:\n  scan_interval_minutes: 15.5\n", {}),
    ("int_from_float_string", "scan:\n  scan_interval_minutes: '15.0'\n", {}),
    ("int_from_bool", "general:\n  port: true\n", {}),
    ("float_from_bool", "ai:\n  min_search_dist: true\n", {}),
    ("int_from_garbage", "general:\n  port: abc\n", {}),
    ("bool_from_garbage", "general:\n  enable_people: maybe\n", {}),
    ("bool_from_int_2", "general:\n  enable_people: 2\n", {}),
    ("str_from_int", "general:\n  tinge_executable: 123\n", {}),
    ("str_from_bool", "general:\n  domain: true\n", {}),
    ("str_from_float", "general:\n  update_check_repo: 1.5\n", {}),
    ("range_similarity_high", "tagging:\n  similarity_threshold: 1.5\n", {}),
    ("range_precision_low", "tagging:\n  target_precision: 0.4\n", {}),
    ("range_iou_edge", "face_recognition:\n  preset: custom\n  rerun_face_iou_dedupe_threshold: 1.0\n", {}),
    ("range_iou_high", "face_recognition:\n  preset: custom\n  rerun_face_iou_dedupe_threshold: 1.01\n", {}),
    (
        "calibrated_normalized",
        "tagging:\n  calibrated_thresholds:\n    sigA:\n      ' Dog ': 0.3\n      CAT: -0.2\n    sigB: {}\n",
        {},
    ),
    ("calibrated_out_of_range", "tagging:\n  calibrated_thresholds:\n    sig:\n      dog: 2.0\n", {}),
    ("calibrated_nan", "tagging:\n  calibrated_thresholds:\n    sig:\n      dog: .nan\n", {}),
    (
        "image_suffixes_legacy",
        "scan:\n  IMAGE_SUFFIXES:\n  - .jpg\n  - .jpeg\n  - .png\n  - .dng\n  - .webp\n",
        {},
    ),
    ("video_suffixes_custom", "scan:\n  VIDEO_SUFFIXES:\n  - .mp4\n  - .m4v\n", {}),
    ("lowercase_suffix_key_ignored", "scan:\n  video_suffixes:\n  - .mp4\n", {}),
    ("unknown_keys", "general:\n  foo: 1\nbogus_section:\n  a: 1\nai:\n  clip_model_embedding_size: 99\n", {}),
    (
        "legacy_general_paths",
        "general:\n  database_dir: /x/database\n  omoide_dir: /x/.omoide\n"
        "  thumb_dir: /x/t\n  models_dir: /x/m\n  database_url: sqlite:///x\n"
        "  is_docker: true\n  is_binary: true\n",
        {},
    ),
    ("presentation_mode_forced_off", "general:\n  presentation_mode: true\n", {}),
    (
        "enums",
        "duplicates:\n  duplicate_auto_handling: delete\n  duplicate_auto_keep_rule: newest\n"
        "tagging:\n  backend: hybrid\n  photo_views: multi\n"
        "video:\n  auto_convert: keep_original\n"
        "face_recognition:\n  preset: custom\n  face_detection_model: buffalo_s\n"
        "  hdbscan_cluster_selection_method: leaf\n",
        {},
    ),
    ("enum_bad_handling", "duplicates:\n  duplicate_auto_handling: KEEP\n", {}),
    ("enum_bad_backend", "tagging:\n  backend: ram\n", {}),
    ("enum_bad_auto_convert", "video:\n  auto_convert: true\n", {}),
    (
        "collections",
        "general:\n  home_widgets:\n  - id: a\n  - id: b\n    enabled: false\n"
        "tagging:\n  custom_tags: [dog, Katze]\n  tag_descriptions:\n    dog: [a dog, a puppy]\n",
        {},
    ),
    ("optional_values", "general:\n  ffmpeg_path: C:/ffmpeg/bin/ffmpeg.exe\n  update_check_repo: null\ntagging:\n  ram_model_path: /m/ram.onnx\n", {}),
    ("section_null", "general: null\n", {}),
    ("section_wrong_type", "scan: 5\n", {}),
    (
        "env_overrides",
        "tagging:\n  custom_tags: []\n",
        {
            "OMOIDE_GENERAL__PORT": "9001",
            "OMOIDE_GENERAL__UPDATE_CHECK_REPO": "null",
            "OMOIDE_GENERAL__TINGE_EXECUTABLE": "C:/tools/my_tinge.exe",
            "OMOIDE_TAGGING__CUSTOM_TAGS": "a, b,,c",
            "OMOIDE_SCAN__VIDEO_SUFFIXES": ".mp4,.mov",
            "OMOIDE_FACE_RECOGNITION__PRESET": "strict",
            "OMOIDE_AI__MIN_SEARCH_DIST": "0.7",
            "OMOIDE_AI__CLIP_MODEL": "ViT-L-14",
            "OMOIDE_EVENTS__EVENTS_ENABLED": "False",
            "OMOIDE_GENERAL__PRESENTATION_MODE": "true",
        },
    ),
    ("env_empty_list_with_yaml_list", "tagging:\n  custom_tags: [x]\n", {"OMOIDE_TAGGING__CUSTOM_TAGS": ""}),
    ("env_scalar_into_missing_list", "", {"OMOIDE_TAGGING__CUSTOM_TAGS": "foo"}),
    ("env_replaces_non_dict_section", "scan: 5\n", {"OMOIDE_SCAN__AUTO_SCAN": "true"}),
    ("env_unknown_top_level", "", {"OMOIDE_FOO": "bar", "OMOIDE_NEW__DEEP__KEY": "1"}),
    ("env_mixed_case_name", "", {"OMOIDE_General__Port": "7000"}),
]

# (value, current value) pairs for _coerce_env_value
COERCE_CASES: list[tuple[str, object]] = [
    ("true", None), ("False", None), (" TRUE ", None), ("null", None), ("NULL", None),
    ("None", None), ("0", None), ("-12", None), ("+7", None), ("007", None),
    ("1_000", None), ("1.5", None), ("-0.25", None), (".5", None), ("5.", None),
    ("1e3", None), ("1E-2", None), ("inf", None), ("-Infinity", None), ("nan", None),
    ("1_0.5", None), ("abc", None), ("", None), ("  ", None), ("a,b", None),
    (" a , b ,, ", None), (",", None), ("x", ["old"]), ("", ["old"]), ("1", ["old"]),
    ("true", True), ("5", 3), ("5", "text"), ("C:/my_dir", None), ("0x10", None),
    ("1 000", None), ("12abc", None), ("--5", None), ("1,5", None),
]


@contextmanager
def env_vars(values: dict[str, str]):
    saved = {k: v for k, v in os.environ.items() if k.startswith("OMOIDE_")}
    for k in saved:
        del os.environ[k]
    os.environ.update(values)
    try:
        yield
    finally:
        for k in list(os.environ):
            if k.startswith("OMOIDE_"):
                del os.environ[k]
        os.environ.update(saved)


def tagged(value: object) -> dict:
    if value is None:
        return {"t": "null"}
    if isinstance(value, bool):
        return {"t": "bool", "v": value}
    if isinstance(value, int):
        return {"t": "int", "v": value}
    if isinstance(value, float):
        return {"t": "float", "v": value if math.isfinite(value) else repr(value)}
    if isinstance(value, list):
        return {"t": "list", "v": value}
    return {"t": "str", "v": value}


def main() -> None:
    root = isolate()
    import yaml  # noqa: E402

    from app.config import _apply_env_overrides, _coerce_env_value, _sanitize_for_save  # noqa: E402
    from app.config.schema import AppSettings  # noqa: E402

    config_dir = root / "omoide"
    seeded_yaml = (config_dir / "config.yaml").read_text()

    def scrub(value):
        if isinstance(value, str):
            return value.replace(str(root), "{{ROOT}}")
        if isinstance(value, list):
            return [scrub(v) for v in value]
        if isinstance(value, dict):
            return {k: scrub(v) for k, v in value.items()}
        return value

    def run(name: str, text: str, env: dict[str, str]) -> dict:
        record: dict = {"name": name, "yaml": text, "env": env}
        try:
            data = yaml.safe_load(text) or {}
            config_data: dict = {}
            config_data.update(data)
            with env_vars(env):
                _apply_env_overrides(config_data)
            model = AppSettings.model_validate(config_data)
            model.general.is_binary = False
            model.general.is_docker = False
        except Exception as exc:  # noqa: BLE001 - recorded as the expected outcome
            record["ok"] = False
            record["error"] = f"{type(exc).__name__}: {str(exc).splitlines()[0]}"
            errors = getattr(exc, "errors", None)
            if callable(errors):
                record["error_locs"] = [
                    {"loc": ".".join(str(p) for p in e["loc"]), "type": e["type"]} for e in errors()
                ]
            return record
        record["ok"] = True
        record["saved"] = scrub(_sanitize_for_save(model))
        record["api"] = scrub(model.model_dump(mode="json"))
        return record

    cases = [run(*case) for case in CASES]
    coerce = [
        {"value": value, "current": current, "result": tagged(_coerce_env_value(value, current))}
        for value, current in COERCE_CASES
    ]
    out = {
        "generator": "scripts/rust_port/dump_config_fixtures.py",
        "root_placeholder": "{{ROOT}}",
        "notes": "ROOT is the isolated base dir; the config dir (default profile) is ROOT/omoide. "
        "static_dir is the cwd-relative default dist/assets.",
        "seeded_yaml": seeded_yaml,
        "cases": cases,
        "coerce": coerce,
    }
    CASES_OUT.parent.mkdir(parents=True, exist_ok=True)
    CASES_OUT.write_text(json.dumps(out, indent=1, ensure_ascii=False) + "\n", encoding="utf-8")
    print(f"{CASES_OUT.relative_to(REPO_ROOT)}: {len(cases)} cases "
          f"({sum(c['ok'] for c in cases)} ok), {len(coerce)} coerce cases")

    real = []
    source = real_config_dir() / "config.yaml"
    if source.exists():
        real.append(run("real_default_profile", source.read_text(), {}))
    REAL_OUT.parent.mkdir(parents=True, exist_ok=True)
    REAL_OUT.write_text(json.dumps({"cases": real}, indent=1, ensure_ascii=False) + "\n", encoding="utf-8")
    print(f"{REAL_OUT.relative_to(REPO_ROOT)}: {len(real)} real configs "
          f"({sum(c['ok'] for c in real)} ok)")


if __name__ == "__main__":
    main()
