"""Diagnostic callers carry the same generation contract and reject bad acks."""
import json
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock

from test_owned_tts import BindingFixtures
from vox_jot_mlx_tts.binding import diagnostic_binding
from vox_jot_mlx_tts.client import Client


class ClientTests(BindingFixtures):
    def client(self):
        client = object.__new__(Client)
        client.process = SimpleNamespace(poll=lambda: None)
        client.source = client.lease_id = client.dependencies_root = client.binding = None
        client.close = Mock()
        def call(path, body, timeout):
            if body["action"] == "release":
                return json.dumps(dict(lease_id=body["lease_id"], released=True))
            return json.dumps(dict(ready=True, leases=1, lease_id=body["lease_id"], binding=body["binding"]))
        client.call = Mock(side_effect=call)
        return client

    def test_unchanged_generation_reuses_claim_and_new_generation_releases_first(self):
        client = self.client()
        binding = self.binding("one")
        client.prepare(self.source("one"), "store", binding)
        client.prepare(self.source("one"), "store", binding)
        self.assertEqual(client.call.call_count, 1)
        changed = self.binding("two")
        client.prepare(self.source("two"), "store", changed)
        self.assertEqual([call.args[1]["action"] for call in client.call.call_args_list], ["acquire", "release", "acquire"])
        self.assertEqual(client.binding, changed)
        client.close.assert_not_called()

    def test_wrong_generation_ack_closes_without_retry(self):
        client = self.client()
        client.call.side_effect = lambda *args, **kwargs: json.dumps(dict(ready=True, leases=1, lease_id=args[1]["lease_id"], binding=self.binding("two")))
        with self.assertRaises(RuntimeError):
            client.prepare(self.source("one"), "store", self.binding("one"))
        client.close.assert_called_once()
        self.assertEqual(client.call.call_count, 1)

    def test_discovery_uses_nested_receipt_and_stable_unreceipted_directory_identity(self):
        source = Path(self.source("one"))
        artifact = "mlx_fixture:one"
        first = diagnostic_binding(artifact, source, source.parent)
        self.assertEqual(first, diagnostic_binding(artifact, source, source.parent))
        (source / ".vox-jot-install.json").write_text(json.dumps(dict(schema=1, artifact_id=artifact, generation="receipt-generation")))
        binding = diagnostic_binding(artifact, source, source.parent)
        self.assertEqual(binding["model_generation"], "receipt-generation")
        nested = source / "payload"
        nested.mkdir()
        (nested / "config.json").write_text("{}")
        (nested / "model.safetensors").write_text("weights")
        nested_binding = diagnostic_binding(artifact, nested, source.parent)
        self.assertEqual(nested_binding["model_root"], str(source))
        self.assertEqual(nested_binding["model_path"], str(nested))
        with self.assertRaises(ValueError):
            diagnostic_binding("mlx_other:one", source, source.parent)

    def test_external_model_link_uses_its_actual_receipt_destination(self):
        logical = Path(self.source("one")) / "external"
        actual = Path(self.source("two"))
        logical.symlink_to(actual, target_is_directory=True)
        binding = diagnostic_binding("mlx_fixture:two", logical, logical.parent)
        self.assertEqual(binding["model_path"], str(actual))
        self.assertEqual(binding["model_root"], str(actual))
