"""Build payload integrity and transaction behavior; no decoder mocks as acceptance."""
import importlib.util
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location("media_builder", ROOT / "scripts/build-media-runtime.py")
builder = importlib.util.module_from_spec(spec)
spec.loader.exec_module(builder)


class MediaBuildTests(unittest.TestCase):
    def test_actual_bundled_payload_and_source_receipt(self):
        root = builder.DESTINATION
        manifest = json.loads((root / "manifest.json").read_text())
        for target in manifest["platforms"]:
            self.assertTrue(builder.validate(root, manifest, target).is_file())
        invalid = json.loads(json.dumps(manifest))
        invalid["sources"]["ffmpeg-9.0.2.tar.xz"] = "0" * 64
        with self.assertRaises(ValueError):
            builder.validate(root, invalid, next(iter(manifest["platforms"])))

    def test_digest_path_and_license_failure_leave_the_original_usable(self):
        root = builder.DESTINATION
        manifest = json.loads((root / "manifest.json").read_text())
        target = next(iter(manifest["platforms"]))
        original = builder.digest(root / manifest["platforms"][target]["path"])
        for field, value in [("sha256", "0" * 64), ("path", "../ffmpeg"),
                             ("configure", ["--enable-gpl"]), ("bytes", 0)]:
            invalid = json.loads(json.dumps(manifest))
            invalid["platforms"][target][field] = value
            with self.assertRaises(ValueError):
                builder.validate(root, invalid, target)
            self.assertEqual(builder.digest(root / manifest["platforms"][target]["path"]), original)

    def test_failed_activation_restores_the_prior_directory(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            old, staging = root / "runtime", root / "staging"
            old.mkdir(); staging.mkdir()
            (old / "receipt").write_text("old")
            (staging / "receipt").write_text("new")
            rename = Path.rename

            def fail_staging(path, destination):
                if path == staging:
                    raise OSError("activation failure")
                return rename(path, destination)

            with patch.object(Path, "rename", fail_staging):
                with self.assertRaises(OSError):
                    builder.activate(staging, old)
            self.assertEqual((old / "receipt").read_text(), "old")
            self.assertFalse(old.with_name("runtime.previous").exists())

    def test_successful_activation_has_one_authority_and_no_backup(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            old, staging = root / "runtime", root / "staging"
            old.mkdir(); staging.mkdir()
            (old / "receipt").write_text("old")
            (staging / "receipt").write_text("new")
            builder.activate(staging, old)
            self.assertEqual((old / "receipt").read_text(), "new")
            self.assertFalse(staging.exists())
            self.assertFalse(old.with_name("runtime.previous").exists())

    def test_interrupted_prior_activation_is_not_silently_overwritten(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            old, staging, backup = root / "runtime", root / "staging", root / "runtime.previous"
            old.mkdir(); staging.mkdir(); backup.mkdir()
            with self.assertRaises(ValueError):
                builder.activate(staging, old)
            self.assertTrue(old.exists() and staging.exists() and backup.exists())


if __name__ == "__main__":
    unittest.main()
