"""Release/version and archive integrity checks; never import the Python app."""
import contextlib
import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import sys
import tempfile
import tomllib
import unittest
from unittest.mock import patch
import zipfile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts"))
sys.path.insert(0, str(ROOT / "scripts/rust_port"))
import release
import ci_release


class ReleaseVersionTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        files = ["rust/Cargo.toml", "rust/Cargo.lock", "CHANGELOG.md"]
        workspace = tomllib.loads((ROOT / "rust/Cargo.toml").read_text(encoding="utf-8"))["workspace"]
        files.extend(f"rust/{member}/Cargo.toml" for member in workspace["members"])
        for name in files:
            target = self.root / name
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(ROOT / name, target)
        overrides = {name:self.root / path for name,path in {
            "RUST_MANIFEST":"rust/Cargo.toml", "CARGO_LOCK":"rust/Cargo.lock", "CHANGELOG":"CHANGELOG.md",
        }.items()}
        overrides["RELEASE_FILES"] = [self.root / name for name in files[:3]]
        self.patches = patch.multiple(release, ROOT=self.root, **overrides)
        self.patches.start()
        self.addCleanup(self.patches.stop)

    def test_bump_updates_rust_without_reresolving_dependencies(self):
        cargo_before = tomllib.loads(release.CARGO_LOCK.read_text())["package"]
        tooling = self.root / "pyproject.toml"
        tooling.write_text('[project]\nname="omoide-reference-tools"\nversion="0.0.0"\n')
        tooling_before = tooling.read_bytes()
        with patch.object(release.subprocess, "run", side_effect=AssertionError("No resolver or git writes")):
            release.write_version("9.9.9")
        self.assertEqual(release.check_versions(), "9.9.9")
        cargo_after = tomllib.loads(release.CARGO_LOCK.read_text())["package"]
        local = release.workspace_packages()
        self.assertEqual([p for p in cargo_before if p["name"] not in local or "source" in p],
                         [p for p in cargo_after if p["name"] not in local or "source" in p])
        self.assertEqual(tooling.read_bytes(), tooling_before)

    def test_cutover_needs_no_python_application_version_files(self):
        self.assertFalse((self.root / "app").exists())
        release.write_version("9.9.9")
        self.assertEqual(release.check_versions(), "9.9.9")
        self.assertFalse((self.root / "app").exists())

    def test_python_only_four_part_version_cannot_break_cargo(self):
        before = release.RUST_MANIFEST.read_bytes()
        with self.assertRaises(ValueError): release.write_version("1.2.3.4")
        self.assertEqual(release.RUST_MANIFEST.read_bytes(), before)

    def test_stale_cargo_lock_is_rejected_before_writes(self):
        text = release.CARGO_LOCK.read_text()
        package = next(iter(release.workspace_packages()))
        text = text.replace(f'name = "{package}"\nversion = "{release.current_version()}"', f'name = "{package}"\nversion = "0.0.0"')
        release.CARGO_LOCK.write_text(text)
        with self.assertRaises(ValueError): release.check_versions()

    def test_tag_must_match_workspace_and_ghcr_repository_is_lowercase(self):
        with patch.dict(os.environ, {"GITHUB_REF":"refs/tags/v0.0.0", "GITHUB_REPOSITORY":"EinAeffchen/Omoide"}):
            with self.assertRaises(ValueError): ci_release.metadata()
        target = self.root / "outputs"
        with patch.dict(os.environ, {"GITHUB_REF":f"refs/tags/v{release.current_version()}",
                                    "GITHUB_REPOSITORY":"EinAeffchen/Omoide", "GITHUB_OUTPUT":str(target)}), contextlib.redirect_stdout(io.StringIO()):
            ci_release.metadata()
        self.assertIn("image=ghcr.io/einaeffchen/omoide-rust", target.read_text())

    def test_changelog_roll_preserves_old_releases(self):
        release.CHANGELOG.write_text("# Changelog\n\n## [Unreleased]\n\n### Fixed\n\n- Native startup\n\n## [0.0.1]\n\n- Previous\n")
        release.roll_changelog("9.9.9", release.unreleased_notes())
        self.assertNotIn(b"\r\n", release.CHANGELOG.read_bytes())
        self.assertEqual(release.section_notes("9.9.9"), "### Fixed\n\n- Native startup")
        self.assertEqual(release.section_notes("0.0.1"), "- Previous")
        self.assertEqual(release.unreleased_notes(), "")

    def test_release_ignores_untracked_assets_but_rejects_tracked_edits(self):
        release.CHANGELOG.write_text("## [Unreleased]\n\n### Fixed\n\n- Test release\n")
        def git(*args):
            if args[0] == "tag":
                return ""
            if args[0] == "status":
                self.assertIn("--untracked-files=no", args)
                return ""
            if args[:2] == ("branch", "--show-current"):
                return "release-test"
            raise AssertionError(args)
        with patch.object(release, "git", side_effect=git), contextlib.redirect_stdout(io.StringIO()):
            release.release("patch", dry_run=True, assume_yes=True)

        def dirty_git(*args):
            if args[0] == "status":
                return " M rust/crates/omoide-server/src/main.rs"
            return git(*args)
        with patch.object(release, "git", side_effect=dirty_git):
            with self.assertRaisesRegex(SystemExit, "Commit or stash"):
                release.release("patch", dry_run=True, assume_yes=True)


class ReleaseArchiveTests(unittest.TestCase):
    def test_windows_download_contains_the_web_bundle_and_runtime(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            stage = root / "build/app"
            (stage / "dist").mkdir(parents=True)
            (stage / "dist/index.html").write_text("complete web bundle")
            (stage / "omoide-desktop.exe").write_bytes(b"native app")
            (stage / "DirectML.dll").write_bytes(b"native runtime")
            installers = root / "build/installers"
            installers.mkdir()
            (installers / "omoide-setup.exe").write_bytes(b"complete installer")
            (root / "build/manifest.json").write_text('{}')
            report = root / "build.json"
            report.write_text(json.dumps({"version":"9.9.9", "target":"x86_64-pc-windows-msvc", "stage":str(stage),
                                          "output":str(stage.parent), "installers":str(installers)}))
            with patch.object(ci_release, "REPO", root), patch.object(ci_release.sys, "platform", "win32"):
                ci_release.collect(report)
            artifacts = root / "out/release"
            archive = next(artifacts.glob("*.zip"))
            with zipfile.ZipFile(archive) as source:
                entries = source.namelist()
            self.assertTrue(any(path.endswith("/dist/index.html") for path in entries))
            self.assertTrue(any(path.endswith("/DirectML.dll") for path in entries))
            self.assertTrue(any(path.endswith("/omoide-desktop.exe") for path in entries))
            for line in next(artifacts.glob("*.sha256")).read_text().splitlines():
                digest, name = line.split("  ", 1)
                self.assertEqual(hashlib.sha256((artifacts / name).read_bytes()).hexdigest(), digest)


if __name__ == "__main__":
    unittest.main()
