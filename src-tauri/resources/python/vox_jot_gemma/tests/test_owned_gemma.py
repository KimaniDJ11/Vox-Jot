import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch
from uuid import uuid4

ROOT = Path(__file__).resolve().parents[5]
sys.path.insert(0, str(ROOT / "speech-runtime"))
sys.path.insert(0, str(Path(__file__).resolve().parents[2]))

import numpy as np
from fastapi.testclient import TestClient
from runtime.session import RuntimeSession
from vox_jot_gemma.app import PROTOCOL, create_app, model_key
from vox_jot_owned_pcm import WarmModels
from vox_jot_gemma.models import local_snapshot, normalize_text


class LeaseTests(unittest.TestCase):
    def setUp(self):
        self.loaded, self.disposed = [], []
        self.models = WarmModels(
            lambda source: self.loaded.append(source) or object(),
            lambda: self.disposed.append(True),
            idle=30,
        )
        self.source = model_key("/models/gemma", "mlx-vlm")
        self.first, self.second = str(uuid4()), str(uuid4())

    def test_warm_reuse_peer_release_and_expiry(self):
        self.models.acquire(self.source, self.first)
        self.models.acquire(self.source, self.second)
        first_model = self.models.model
        self.models.release(self.first, unload=True)
        self.assertIs(self.models.require(self.source, self.second), first_model)
        with patch("vox_jot_owned_pcm.time.monotonic", return_value=10):
            self.models.release(self.second)
        with patch("vox_jot_owned_pcm.time.monotonic", return_value=20):
            self.models.acquire(self.source, self.first)
        self.assertEqual(self.loaded, [self.source])
        with patch("vox_jot_owned_pcm.time.monotonic", return_value=30):
            self.models.release(self.first)
        with patch("vox_jot_owned_pcm.time.monotonic", return_value=61):
            self.models.expire()
        self.assertIsNone(self.models.model)
        self.assertEqual(self.disposed, [True])

    def test_other_backend_cannot_evict_a_live_model(self):
        self.models.acquire(self.source, self.first)
        with self.assertRaises(RuntimeError):
            self.models.acquire(model_key("/models/gemma", "transformers"), self.second)
        self.assertIsNotNone(self.models.require(self.source, self.first))
        self.models.release(self.first, unload=True)
        self.assertIsNone(self.models.model)

    def test_invalid_claim_cannot_dispose_a_released_model(self):
        self.models.acquire(self.source, self.first)
        self.models.release(self.first)
        with self.assertRaises(ValueError):
            self.models.acquire(model_key("/models/other", "mlx-vlm"), "invalid")
        self.assertEqual(self.loaded, [self.source])
        self.assertEqual(self.disposed, [])

    def test_claims_are_bounded_and_duplicate_acquisition_is_idempotent(self):
        self.models.acquire(self.source, self.first)
        self.models.acquire(self.source, self.first)
        for _ in range(self.models.MAX_LEASES - 1):
            self.models.acquire(self.source, str(uuid4()))
        with self.assertRaises(RuntimeError):
            self.models.acquire(self.source, str(uuid4()))
        self.assertEqual(len(self.models.leases), 64)

    def test_active_request_blocks_release_and_duplicate_begin(self):
        self.models.acquire(self.source, self.first)
        self.models.begin_stream(self.source, self.first)
        with self.assertRaises(RuntimeError):
            self.models.release(self.first)
        with self.assertRaises(RuntimeError):
            self.models.begin_stream(self.source, self.first)
        self.models.end_stream(self.second)
        self.assertTrue(self.models.streaming)
        self.models.end_stream(self.first)
        self.models.release(self.first, unload=True)


class TransportTests(unittest.TestCase):
    def setUp(self):
        session = RuntimeSession(str(uuid4()), "a" * 64)
        self.session = session
        self.headers = {
            "authorization": "Bearer " + session.token,
            "x-vox-jot-runtime-session": session.session_id,
        }
        self.calls, self.loaded, self.stopped = [], [], []

        class Transcriber:
            def transcribe(inner, audio):
                self.calls.append(audio.copy())
                return "where is that"

        self.app = create_app(
            session,
            loader=lambda source: self.loaded.append(source) or Transcriber(),
            dispose=lambda: None,
        )
        self.app.state.port = 12000
        self.app.state.stop_failed_runtime = lambda: self.stopped.append(True)
        self.client = TestClient(self.app)
        self.client.__enter__()
        self.lease = str(uuid4())

    def tearDown(self):
        self.client.__exit__(None, None, None)

    def acquire(self, **overrides):
        return self.client.post(
            "/runtime/models",
            headers=self.headers,
            json={
                "action": "acquire",
                "model": "/models/gemma",
                "backend": "mlx-vlm",
                "lease_id": self.lease,
                **overrides,
            },
        )

    def pcm(self, data=b"\0" * 16, **overrides):
        return self.client.post(
            "/v1/audio/transcriptions/pcm",
            headers=self.headers,
            content=data,
            params={
                "model": "/models/gemma",
                "backend": "mlx-vlm",
                "lease_id": self.lease,
                **overrides,
            },
        )

    def test_unauthenticated_or_other_session_cannot_load_or_read_identity(self):
        self.assertEqual(self.client.get("/runtime/session").status_code, 401)
        self.assertEqual(self.client.post("/runtime/models", json={}).status_code, 401)
        self.assertEqual(
            self.client.get(
                "/runtime/session",
                headers={**self.headers, "x-vox-jot-runtime-session": str(uuid4())},
            ).status_code,
            401,
        )
        self.assertEqual(self.loaded, [])

    def test_identity_exposes_protocol_and_process_but_no_credential(self):
        identity = self.client.get("/runtime/session", headers=self.headers).json()
        self.assertEqual(identity["adapter"], "vox-jot-gemma-audio")
        self.assertIn("pcm-transcription", identity["capabilities"])
        self.assertNotIn("token", identity)

    def test_live_and_file_pcm_reuse_one_processor_and_confirm_exact_claim(self):
        self.assertEqual(self.acquire().json()["lease_id"], self.lease)
        samples = np.array([0.12, -0.78, 1.0, 0.0], dtype="<f4")
        for _ in range(2):
            result = self.pcm(samples.tobytes())
            self.assertEqual(result.status_code, 200)
            self.assertEqual(result.json()["text"], "where is that")
            self.assertEqual(result.json()["lease_id"], self.lease)
            self.assertEqual(result.json()["_vox_jot_timing_ms"]["temp_wav_write"], 0)
        self.assertEqual(len(self.loaded), 1)
        np.testing.assert_array_equal(self.calls[0], samples)

    def test_release_rejects_stale_output_and_does_not_cancel_peer(self):
        self.acquire()
        peer = str(uuid4())
        self.acquire(lease_id=peer)
        result = self.client.post(
            "/runtime/models",
            headers=self.headers,
            json={"action": "release", "lease_id": self.lease, "unload": True},
        )
        self.assertEqual(result.json()["leases"], 1)
        self.assertTrue(result.json()["released"])
        self.assertEqual(self.pcm().status_code, 400)
        self.assertEqual(self.pcm(lease_id=peer).status_code, 200)
        self.assertEqual(self.stopped, [])

    def test_invalid_audio_and_model_metadata_never_enter_inference(self):
        self.acquire()
        for data, fields in [
            (b"", {}),
            (b"abc", {}),
            (np.array([float("nan")], dtype="<f4").tobytes(), {}),
            (b"\0" * 4, {"sample_rate": 8000}),
            (b"\0" * 4, {"backend": "wrong"}),
        ]:
            self.assertEqual(self.pcm(data, **fields).status_code, 400)
        self.assertEqual(self.calls, [])
        self.assertEqual(self.stopped, [])

    def test_control_and_chunked_pcm_bodies_are_bounded_before_provider_access(self):
        self.acquire()
        response = self.client.post(
            "/runtime/models", headers=self.headers, content=b"x" * 8193
        )
        self.assertEqual(response.status_code, 413)
        with patch.dict(PROTOCOL, {"max_pcm_samples": 1}):
            app = create_app(
                self.session,
                loader=lambda _: self.app.state.models.model,
                dispose=lambda: None,
            )
        with TestClient(app) as client:
            self.assertEqual(
                client.post(
                    "/runtime/models",
                    headers=self.headers,
                    json={
                        "action": "acquire",
                        "model": "/models/gemma",
                        "backend": "transformers",
                        "lease_id": self.lease,
                    },
                ).status_code,
                200,
            )
            self.assertEqual(
                client.post(
                    "/v1/audio/transcriptions/pcm",
                    headers=self.headers,
                    params={
                        "model": "/models/gemma",
                        "backend": "transformers",
                        "lease_id": self.lease,
                    },
                    content=b"\0" * 8,
                ).status_code,
                413,
            )
        self.assertEqual(self.calls, [])

    def test_loader_failure_revokes_readiness_instead_of_publishing_a_claim(self):
        def fail(_):
            raise RuntimeError("weight load failed")

        self.app.state.models.loader = fail
        self.assertEqual(self.acquire().status_code, 409)
        self.assertIsNone(self.app.state.models.model)
        self.assertEqual(self.app.state.models.leases, set())

    def test_failed_gpu_inference_revokes_runtime_and_releases_active_request(self):
        self.acquire()

        def fail(_):
            raise ValueError("GPU execution failed")

        self.app.state.models.model.transcribe = fail
        self.assertEqual(self.pcm().status_code, 502)
        self.assertTrue(self.stopped)
        self.assertFalse(self.app.state.models.streaming)
        self.assertEqual(self.pcm().status_code, 503)


class SourceTests(unittest.TestCase):
    def test_checkpoint_code_and_remote_repo_cannot_become_local_readiness(self):
        with self.assertRaises(ValueError):
            local_snapshot("google/gemma-4-E2B-it")
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory)
            (path / "config.json").write_text(
                json.dumps(
                    {"model_type": "gemma4", "auto_map": {"AutoModel": "evil.py"}}
                )
            )
            with self.assertRaises(ValueError):
                local_snapshot(directory)

    def test_transcription_normalization_keeps_the_existing_response_contract(self):
        self.assertEqual(
            normalize_text(
                {"answer": "<|channel|>analysis hidden<|channel|>final where\nis that"}
            ),
            "where is that",
        )


if __name__ == "__main__":
    unittest.main()
