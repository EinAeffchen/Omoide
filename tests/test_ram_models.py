"""Automatic RAM++ setup, cache recovery, and nonblocking configuration."""
import asyncio
from concurrent.futures import ThreadPoolExecutor
import hashlib
import importlib
import io
import json
import os
from pathlib import Path
import tempfile
import threading
import unittest
from unittest.mock import patch
from urllib.error import URLError


class RamModelDownloadTests(unittest.TestCase):
    def setUp(self):
        from app import ram_models
        self.models = ram_models
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name) / "models"
        environment = patch.dict(os.environ, {"APPDATA": self.temporary.name,
                                              "XDG_CONFIG_HOME": self.temporary.name})
        environment.start()
        self.addCleanup(environment.stop)
        self.payloads = {
            ram_models.MODEL_FILE: b"a tiny test model",
            "tag_embeddings.npy": b"test embeddings",
            "ram_tag_list.txt": b"dog\ncat\n",
            "ram_tag_list_threshold.txt": b"0.8\n0.9\n",
            "LICENSE": b"test model license",
        }
        manifest = tuple(ram_models.ModelFile(name, len(data), hashlib.sha256(data).hexdigest())
                         for name, data in self.payloads.items())
        files_patch = patch.object(ram_models, "REQUIRED_FILES", manifest)
        files_patch.start()
        self.addCleanup(files_patch.stop)
        network_patch = patch.object(ram_models, "urlopen", side_effect=self.fetch)
        self.network = network_patch.start()
        self.addCleanup(network_patch.stop)
        self.directory = ram_models.default_model_directory(self.root)

    def fetch(self, url, timeout):
        self.assertEqual(timeout, self.models.DOWNLOAD_TIMEOUT_SECONDS)
        prefix = f"https://huggingface.co/{self.models.MODEL_REPO}/resolve/{self.models.MODEL_REVISION}/"
        self.assertTrue(url.startswith(prefix))
        return io.BytesIO(self.payloads[url.removeprefix(prefix)])

    def wait_for_worker(self):
        worker = self.models._workers[str(self.directory.resolve())]
        worker.join(timeout=5)
        self.assertFalse(worker.is_alive(), "model download worker did not finish")

    def test_downloads_complete_verified_bundle_and_reports_ready(self):
        model = self.models.ensure_ram_model_files(self.root)
        self.assertEqual(model, self.directory / self.models.MODEL_FILE)
        for name, data in self.payloads.items():
            self.assertEqual((self.directory / name).read_bytes(), data)
        marker = json.loads((self.directory / ".complete").read_text())
        self.assertEqual(marker["revision"], self.models.MODEL_REVISION)
        status = self.models.ram_model_status(self.root)
        self.assertEqual(status["status"], "ready")
        self.assertEqual(status["downloaded_bytes"], sum(map(len, self.payloads.values())))

    def test_complete_cache_loads_offline_without_network(self):
        first = self.models.ensure_ram_model_files(self.root)
        self.network.reset_mock(side_effect=True)
        self.network.side_effect = URLError("offline")
        self.assertEqual(self.models.ensure_ram_model_files(self.root), first)
        self.network.assert_not_called()

    def test_only_missing_support_file_is_downloaded(self):
        self.models.ensure_ram_model_files(self.root)
        (self.directory / "ram_tag_list.txt").unlink()
        self.network.reset_mock()
        self.models.ensure_ram_model_files(self.root)
        self.assertEqual(self.network.call_count, 1)
        self.assertTrue(self.network.call_args.args[0].endswith("/ram_tag_list.txt"))

    def test_same_size_corrupt_file_is_verified_and_replaced(self):
        self.models.ensure_ram_model_files(self.root)
        path = self.directory / "tag_embeddings.npy"
        stamp = path.stat()
        path.write_bytes(b"X" * len(self.payloads["tag_embeddings.npy"]))
        os.utime(path, ns=(stamp.st_atime_ns, stamp.st_mtime_ns + 10000000))
        self.network.reset_mock()
        self.models.ensure_ram_model_files(self.root)
        self.assertEqual(self.network.call_count, 1)
        self.assertEqual(path.read_bytes(), self.payloads["tag_embeddings.npy"])

    def test_incomplete_download_is_not_published_or_marked_ready(self):
        self.network.side_effect = lambda *args, **kwargs: io.BytesIO(b"short")
        with self.assertRaisesRegex(ValueError, "verification failed"):
            self.models.ensure_ram_model_files(self.root)
        self.assertFalse((self.directory / self.models.MODEL_FILE).exists())
        self.assertFalse((self.directory / ".complete").exists())
        self.assertEqual(list(self.directory.rglob("*.part")), [])
        self.assertEqual(self.models.ram_model_status(self.root)["status"], "error")

    def test_wrong_checksum_is_rejected_even_with_correct_size(self):
        data = self.payloads[self.models.MODEL_FILE]
        self.network.side_effect = lambda *args, **kwargs: io.BytesIO(b"X" * len(data))
        with self.assertRaisesRegex(ValueError, "verification failed"):
            self.models.ensure_ram_model_files(self.root)
        self.assertFalse((self.directory / self.models.MODEL_FILE).exists())

    def test_retry_preserves_completed_files_after_network_failure(self):
        def fail_second(url, timeout):
            if url.endswith("tag_embeddings.npy"):
                raise URLError("offline")
            return self.fetch(url, timeout)
        self.network.side_effect = fail_second
        with self.assertRaises(URLError):
            self.models.ensure_ram_model_files(self.root)
        self.assertTrue((self.directory / self.models.MODEL_FILE).is_file())
        self.network.reset_mock()
        self.network.side_effect = self.fetch
        self.models.ensure_ram_model_files(self.root)
        self.assertEqual(self.network.call_count, len(self.payloads) - 1)
        self.assertEqual(self.models.ram_model_status(self.root)["status"], "ready")

    def test_concurrent_loads_share_downloaded_files(self):
        with ThreadPoolExecutor(max_workers=2) as executor:
            results = list(executor.map(self.models.ensure_ram_model_files, [self.root, self.root]))
        self.assertEqual(results[0], results[1])
        self.assertEqual(self.network.call_count, len(self.payloads))

    def test_background_prepare_does_not_block_or_start_duplicate_workers(self):
        entered, release = threading.Event(), threading.Event()
        def paused(url, timeout):
            entered.set()
            if not release.wait(timeout=5):
                raise TimeoutError("test download did not resume")
            return self.fetch(url, timeout)
        self.network.side_effect = paused
        self.models.prepare_ram_model_in_background(self.root)
        self.assertTrue(entered.wait(timeout=2))
        try:
            worker = self.models._workers[str(self.directory.resolve())]
            self.models.prepare_ram_model_in_background(self.root)
            self.assertIs(self.models._workers[str(self.directory.resolve())], worker)
            self.assertEqual(self.models.ram_model_status(self.root)["status"], "downloading")
        finally:
            release.set()
            self.wait_for_worker()
        self.assertEqual(self.network.call_count, len(self.payloads))
        self.assertEqual(self.models.ram_model_status(self.root)["status"], "ready")

    def test_background_error_can_be_retried_on_another_save(self):
        self.network.side_effect = URLError("offline")
        with self.assertLogs("app", level="ERROR"):
            self.models.prepare_ram_model_in_background(self.root)
            self.wait_for_worker()
        self.assertEqual(self.models.ram_model_status(self.root)["status"], "error")
        self.network.side_effect = self.fetch
        self.models.prepare_ram_model_in_background(self.root)
        self.wait_for_worker()
        self.assertEqual(self.models.ram_model_status(self.root)["status"], "ready")

    def test_custom_path_never_downloads_or_overwrites_files(self):
        path = Path(self.temporary.name) / "custom/model.onnx"
        self.assertEqual(self.models.resolve_ram_model_path(str(path), self.root), path)
        self.models.prepare_ram_model_in_background(self.root, str(path))
        self.assertEqual(self.models.ram_model_status(self.root, str(path))["status"], "error")
        self.network.assert_not_called()
        self.assertFalse(self.root.exists())

    def test_idle_status_does_not_start_a_download(self):
        self.assertEqual(self.models.ram_model_status(self.root)["status"], "idle")
        self.network.assert_not_called()

    def test_saving_enabled_ram_without_override_starts_preparation(self):
        config = importlib.import_module("app.api.config")
        candidate = config.settings.model_copy(deep=True)
        candidate.tagging.backend = "hybrid"
        candidate.tagging.auto_tagging = True
        candidate.tagging.ram_model_path = None
        with patch.object(config, "save_settings"), \
            patch.object(config, "_removed_media_dirs", return_value=[]), \
            patch.object(config, "schedule_custom_auto_tagging"), \
            patch.object(self.models, "prepare_ram_model_in_background") as prepare:
            asyncio.run(config.save_settings_endpoint(config.SaveSettingsRequest(settings=candidate)))
            prepare.assert_called_once_with(candidate.general.models_dir, None)

    def test_saving_clip_or_disabled_tagging_does_not_prepare_ram(self):
        config = importlib.import_module("app.api.config")
        for enabled, backend in ((True, "clip"), (False, "hybrid")):
            candidate = config.settings.model_copy(deep=True)
            candidate.tagging.backend, candidate.tagging.auto_tagging = backend, enabled
            with self.subTest(enabled=enabled, backend=backend), \
                patch.object(config, "save_settings"), \
                patch.object(config, "_removed_media_dirs", return_value=[]), \
                patch.object(config, "schedule_custom_auto_tagging"), \
                patch.object(self.models, "prepare_ram_model_in_background") as prepare:
                asyncio.run(config.save_settings_endpoint(config.SaveSettingsRequest(settings=candidate)))
                prepare.assert_not_called()


if __name__ == "__main__":
    unittest.main()
