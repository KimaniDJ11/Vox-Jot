import importlib
import itertools
import os
import tempfile
import unittest
from dataclasses import replace
from pathlib import Path
from unittest import mock

from fastapi.testclient import TestClient

from vox_jot_speech.session import RuntimeSession, SESSION_HEADER


_runtime_root = tempfile.TemporaryDirectory(prefix="vox-jot-runtime-api-tests-")
with mock.patch.dict(
    os.environ,
    {
        "SPEECH_MODEL_STORE": str(Path(_runtime_root.name) / "models"),
        "SPEECH_RUNTIME_STATE_DIR": str(Path(_runtime_root.name) / "state"),
        "SPEECH_VOICE_PROFILES_DIR": "",
    },
):
    runtime_app = importlib.import_module("vox_jot_speech.app")


TEST_SESSION = RuntimeSession("550e8400-e29b-41d4-a716-446655440000", "b" * 64)


def authenticated_client():
    runtime_app.app.state.session = TEST_SESSION
    runtime_app.app.state.port = 1
    return TestClient(runtime_app.app, headers={"authorization": f"Bearer {TEST_SESSION.token}", SESSION_HEADER: TEST_SESSION.session_id})


_preparation_revisions = itertools.count(1)

def next_preparation_revision():
    return next(_preparation_revisions)

def model_binding_payload(spec, root):
    return {"provider_id": spec.provider_id, "model_id": spec.model_id,
            "preparation_revision": next_preparation_revision(), "model_path": str(root), "model_root": str(root), "model_generation": "observed:test"}


def tearDownModule():
    _runtime_root.cleanup()


class ProfileRequestTest(unittest.TestCase):
    def test_retired_selection_route_and_file_cannot_choose_a_model_or_profile(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            state = root / "state"
            state.mkdir()
            selection = state / "selection.json"
            original = '{"provider_id":"openvoice","model_id":"openvoice","profile_id":"../invalid"}'
            selection.write_text(original)
            test_config = replace(runtime_app.config, state_dir=state, model_store=root / "models")
            with mock.patch.object(runtime_app, "config", test_config):
                client = authenticated_client()
                self.assertEqual(client.post("/listen/selection", json={"provider_id":"openvoice"}).status_code, 404)
                self.assertNotIn("selection", client.get("/listen/catalog").json())
                self.assertEqual(client.post("/v1/audio/speech", json={"input":"hello"}).status_code, 422)
            self.assertEqual(selection.read_text(), original)

    def test_catalog_ignores_model_candidate_that_is_a_file(self):
        spec = next(
            spec for spec in runtime_app.ENGINE_SPECS if spec.provider_id == "openvoice"
        )
        with tempfile.TemporaryDirectory() as temporary_dir:
            model_store = Path(temporary_dir)
            malformed_candidate = model_store / spec.model_dirs[-1]
            malformed_candidate.parent.mkdir(parents=True, exist_ok=True)
            malformed_candidate.write_bytes(b"partial download")
            test_config = replace(runtime_app.config, model_store=model_store)

            with mock.patch.object(runtime_app, "config", test_config):
                payload = runtime_app.catalog_payload()

            self.assertFalse(
                any(model["id"] == spec.model_id for model in payload["models"])
            )

    def test_speech_rejects_invalid_profile_id_before_synthesis(self):
        spec = runtime_app.ENGINE_SPECS[0]
        with tempfile.TemporaryDirectory() as temporary_dir:
            resolved = (spec, Path(temporary_dir), )
            with (
                mock.patch.object(runtime_app, "resolve_target", return_value=resolved),
                mock.patch.object(runtime_app.host, "synthesize") as synthesize,
            ):
                response = authenticated_client().post(
                    "/v1/audio/speech",
                    json={"job_revision": next_preparation_revision(), "input": "hello", "profile_id": "/tmp/outside", "model_binding": model_binding_payload(spec, Path(temporary_dir))},
                )

            self.assertEqual(response.status_code, 400)
            self.assertIn("canonical UUID", response.json()["detail"])
            synthesize.assert_not_called()

    def test_voice_conversion_rejects_invalid_profile_id_before_conversion(self):
        spec = next(
            spec for spec in runtime_app.ENGINE_SPECS if spec.provider_id == "openvoice"
        )
        with tempfile.TemporaryDirectory() as temporary_dir:
            root = Path(temporary_dir)
            source_audio = root / "source.wav"
            source_audio.write_bytes(b"wave fixture")
            with (
                mock.patch.object(runtime_app, "engine_for_request", return_value=spec),
                mock.patch.object(runtime_app, "discover_model", return_value=root),
                mock.patch.object(runtime_app.host, "convert_voice") as convert_voice,
            ):
                response = authenticated_client().post(
                    "/v1/audio/voice-conversion",
                    json={
                        "job_revision": next_preparation_revision(),
                        "source_audio_path": str(source_audio),
                        "profile_id": "../outside",
                        "model_binding": model_binding_payload(spec, root),
                    },
                )

            self.assertEqual(response.status_code, 400)
            self.assertIn("canonical UUID", response.json()["detail"])
            convert_voice.assert_not_called()


if __name__ == "__main__":
    unittest.main()
