"""Diagnostics select exactly the app-prepared runtime, without starting it."""

import hashlib
import json
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "src-tauri/resources/python"))
from vox_jot_owned_client import prepared_core


class PreparedCoreTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        root = Path(temporary.name)
        self.core = root / "runtime/current"
        self.adapter = root / "adapter"
        self.python = root / "environment/bin/python"
        self.protocol = {"adapter_version": "current-core", "protocol_version": 1}
        for directory in (self.core / ".python/bin", self.adapter, self.python.parent):
            directory.mkdir(parents=True)
        self.python.touch()
        (self.core / ".python/bin/python3").touch()
        (self.core / "protocol.json").write_text(json.dumps(self.protocol))
        (self.adapter / "protocol.json").write_text(json.dumps({"adapter_version": "adapter-v1"}))
        (self.adapter / "requirements.txt").write_bytes(b"pinned-requirement==1\n")
        self.receipt = {
            "adapter_version": "adapter-v1",
            "requirements_sha256": hashlib.sha256((self.adapter / "requirements.txt").read_bytes()).hexdigest(),
            "core_version": "current-core", "core_root": str(self.core),
        }
        self.write_receipt()

    def write_receipt(self):
        (self.python.parent.parent / "prepared.json").write_text(json.dumps(self.receipt))

    def test_receipt_chooses_prepared_core_even_when_older_core_exists(self):
        stale = self.core.parent / "000-old-core"
        (stale / ".python/bin").mkdir(parents=True)
        (stale / ".python/bin/python3").touch()
        (stale / "protocol.json").write_text(json.dumps({**self.protocol, "adapter_version": "old"}))
        self.assertEqual(prepared_core(self.python, self.adapter, self.protocol), self.core)

    def test_dependency_profile_can_stay_current_when_bundled_control_protocol_changes(self):
        (self.adapter / "environment.json").write_text(json.dumps({"version": "adapter-v1"}))
        (self.adapter / "protocol.json").write_text(json.dumps({"adapter_version": "adapter-v2"}))
        self.assertEqual(prepared_core(self.python, self.adapter, self.protocol), self.core)
        (self.adapter / "environment.json").write_text(json.dumps({"version": "different-dependencies"}))
        with self.assertRaises(RuntimeError):
            prepared_core(self.python, self.adapter, self.protocol)

    def test_python_symlink_keeps_environment_receipt_owner(self):
        self.python.unlink()
        self.python.symlink_to(self.core / ".python/bin/python3")
        self.assertEqual(prepared_core(self.python, self.adapter, self.protocol), self.core)

    def test_stale_or_incomplete_preparation_is_rejected(self):
        original = self.receipt.copy()
        for key in original:
            for value in (None, "stale"):
                with self.subTest(key=key, value=value):
                    self.receipt = {**original, key: value}
                    self.write_receipt()
                    with self.assertRaises((RuntimeError, TypeError, OSError)):
                        prepared_core(self.python, self.adapter, self.protocol)
            self.receipt = {k: v for k, v in original.items() if k != key}
            self.write_receipt()
            with self.assertRaises((RuntimeError, KeyError)):
                prepared_core(self.python, self.adapter, self.protocol)

    def test_core_protocol_and_embedded_interpreter_are_required(self):
        (self.core / "protocol.json").write_text(json.dumps({**self.protocol, "adapter_version": "old"}))
        with self.assertRaises(RuntimeError):
            prepared_core(self.python, self.adapter, self.protocol)
        (self.core / "protocol.json").write_text(json.dumps(self.protocol))
        (self.core / ".python/bin/python3").unlink()
        with self.assertRaises(RuntimeError):
            prepared_core(self.python, self.adapter, self.protocol)


if __name__ == "__main__":
    unittest.main()
