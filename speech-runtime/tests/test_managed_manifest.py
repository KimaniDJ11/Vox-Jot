"""Structural manifest checks; these fixtures do not load model tensors."""
import copy
import json
import os
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from vox_jot_speech.config import ENGINE_SPECS, load_engine_specs, load_runtime_config
from vox_jot_speech.engine_worker import EngineWorker
from vox_jot_speech.layout import checkpoint_root, payload_root


class ManagedManifestTest(unittest.TestCase):
    def test_production_manifest_drives_every_layout_and_worker_checkpoint(self):
        for spec in ENGINE_SPECS:
            with self.subTest(model=spec.model_id), tempfile.TemporaryDirectory() as temporary:
                root = Path(temporary)
                checkpoint = root / spec.layout['checkpoint_dirs'][0]
                self.assertIsNone(payload_root(spec, root))
                for name in spec.layout['required_files']:
                    path = checkpoint / name
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_bytes(b'')
                self.assertIsNone(payload_root(spec, root))
                for name in spec.layout['required_files']:
                    (checkpoint / name).write_bytes(b'structural fixture only')
                for name in spec.layout['required_dirs']:
                    directory = checkpoint / name
                    directory.mkdir(parents=True, exist_ok=True)
                    self.assertIsNone(payload_root(spec, root))
                    (directory / 'voice.pth').write_bytes(b'structural fixture')
                self.assertEqual(checkpoint_root(spec, root), checkpoint)
                worker = EngineWorker(spec.provider_id, spec.model_id, root, root / 'state', None)
                self.assertEqual(worker._checkpoint_root(), checkpoint)
                with mock.patch('vox_jot_speech.engine_worker.checkpoint_root', side_effect=AssertionError('warm path probed files')):
                    self.assertEqual(worker._checkpoint_root(), checkpoint)
                (checkpoint / spec.layout['required_files'][0]).unlink()
                self.assertIsNone(payload_root(spec, root))

    def test_manifest_rejects_duplicate_identity_protocol_drift_and_unsafe_paths(self):
        source = Path(__file__).resolve().parents[2] / 'src-tauri/resources/python/vox_jot_speech/models.generated.json'
        original = json.loads(source.read_text())
        invalid = []
        duplicate = copy.deepcopy(original)
        duplicate['models'].append(duplicate['models'][0])
        invalid.append(duplicate)
        version = copy.deepcopy(original)
        version['protocol']['adapter_version'] = 'wrong'
        invalid.append(version)
        for unsafe in ('../outside', '/outside', 'C:/outside', 'a\\b'):
            manifest = copy.deepcopy(original)
            manifest['models'][0]['layout']['required_files'] = [unsafe]
            invalid.append(manifest)
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / 'manifest.json'
            for manifest in invalid:
                path.write_text(json.dumps(manifest))
                with self.assertRaises(ValueError):
                    load_engine_specs(path)

    def test_app_managed_paths_are_required_without_developer_fallback(self):
        with mock.patch.dict(os.environ, {}, clear=True), self.assertRaises(ValueError):
            load_runtime_config()
