import json
from pathlib import Path
import struct
import sys
from types import SimpleNamespace
import unittest
from unittest.mock import patch
from uuid import uuid4

REPO = Path(__file__).resolve().parents[5]
sys.path.insert(0, str(REPO / "speech-runtime"))
sys.path.insert(0, str(Path(__file__).resolve().parents[2]))

from fastapi.testclient import TestClient
from runtime.session import RuntimeSession
from vox_jot_mlx_diarization.app import create_app
from vox_jot_mlx_diarization.model import Sortformer, speaker_turn, load_model


class AlgorithmTests(unittest.TestCase):
    def test_offline_uses_waveform_and_original_threshold(self):
        calls = []
        model = SimpleNamespace(
            generate=lambda audio, **options: (
                calls.append((audio, options))
                or SimpleNamespace(
                    segments=[{"speaker": 2, "start": 0.125, "end": 1.25}]
                )
            )
        )
        audio = object()
        result = Sortformer(model, "mlx-sortformer-4spk-v1").diarize(audio)
        self.assertIs(calls[0][0], audio)
        self.assertEqual(
            calls[0][1], {"sample_rate": 16000, "threshold": 0.5, "verbose": False}
        )
        self.assertEqual(
            result,
            [
                {
                    "speaker_id": "2",
                    "start_ms": 125,
                    "end_ms": 1250,
                    "confidence": None,
                    "source_model_id": "mlx-sortformer-4spk-v1",
                }
            ],
        )

    def test_stream_keeps_all_absolute_turns_and_original_chunking(self):
        calls = []

        def stream(audio, **options):
            calls.append((audio, options))
            yield SimpleNamespace(
                segments=[SimpleNamespace(speaker="a", start=7.5, end=9.0)]
            )
            yield SimpleNamespace(segments=[])
            yield SimpleNamespace(
                segments=[
                    {
                        "speaker_id": "b",
                        "start_time": 42,
                        "end_time": 43,
                        "confidence": 0.75,
                    }
                ]
            )

        model = Sortformer(
            SimpleNamespace(generate_stream=stream), "mlx-sortformer-4spk-v2-1"
        )
        result = model.diarize(object())
        self.assertEqual([turn["start_ms"] for turn in result], [7500, 42000])
        self.assertEqual(result[1]["confidence"], 0.75)
        self.assertEqual(
            calls[0][1], {"sample_rate": 16000, "chunk_duration": 5.0, "verbose": False}
        )

    def test_empty_reversed_and_non_finite_turns(self):
        for segment in [{"start": 3, "end": 2}, {"start": -3, "end": -2}]:
            self.assertIsNone(speaker_turn(segment, "mlx-sortformer-4spk-v1"))
        for segment in [
            {"start": float("nan"), "end": 2},
            {"start": 1, "end": float("inf")},
            {"start": 1, "end": 2, "confidence": float("nan")},
        ]:
            with self.assertRaises(ValueError):
                speaker_turn(segment, "mlx-sortformer-4spk-v1")

    def test_unknown_or_missing_local_model_never_enters_remote_loading(self):
        for model, source in [
            ("repo-alias", "/models"),
            ("mlx-sortformer-4spk-v1", "relative"),
            ("mlx-sortformer-4spk-v1", "/definitely-missing-vox-jot-model"),
        ]:
            with self.assertRaises(ValueError):
                load_model(json.dumps([model, source]))


class OwnedDiarizationTests(unittest.TestCase):
    def setUp(self):
        self.loaded, self.disposed, self.calls = [], [], []
        self.session = RuntimeSession(str(uuid4()), "private-test-token")
        self.headers = {
            "authorization": "Bearer private-test-token",
            "x-vox-jot-runtime-session": self.session.session_id,
        }
        self.id, self.peer = str(uuid4()), str(uuid4())
        self.model_id, self.source = "mlx-sortformer-4spk-v1", "/models/sortformer"
        self.fail = False

        def loader(key):
            self.loaded.append(key)
            return SimpleNamespace(diarize=self.infer)

        self.app = create_app(self.session, loader, lambda: self.disposed.append(True))
        self.app.state.port = 1
        self.client = TestClient(self.app)

    def infer(self, audio):
        self.calls.append(audio.copy())
        if self.fail:
            raise RuntimeError("GPU inference failed")
        return [
            {
                "speaker_id": "0",
                "start_ms": 0,
                "end_ms": 1000,
                "source_model_id": self.model_id,
                "confidence": None,
            }
        ]

    def model(self, action="acquire", lease=None, **options):
        return self.client.post(
            "/runtime/models",
            headers=self.headers,
            json={
                "action": action,
                "model": self.source,
                "backend": self.model_id,
                "lease_id": lease or self.id,
                **options,
            },
        )

    def pcm(self, body=struct.pack("<2f", 0.25, -0.5), **options):
        return self.client.post(
            "/v1/audio/diarization/pcm",
            headers=self.headers,
            content=body,
            params={
                "model": self.source,
                "backend": self.model_id,
                "lease_id": self.id,
                **options,
            },
        )

    def test_authentication_precedes_model_or_inference(self):
        self.assertEqual(self.client.post("/runtime/models", json={}).status_code, 401)
        self.assertEqual(self.client.post("/v1/audio/diarization/pcm").status_code, 401)
        self.assertFalse(self.loaded)

    def test_ready_warm_pcm_and_released_cache_have_one_owner(self):
        self.assertEqual(self.model().status_code, 200)
        for _ in range(3):
            result = self.pcm()
            self.assertEqual(result.status_code, 200)
            self.assertEqual(result.json()["lease_id"], self.id)
            self.assertEqual(
                result.json()["speaker_turns"][0]["source_model_id"], self.model_id
            )
            self.assertEqual(result.json()["_vox_jot_timing_ms"]["temp_wav_write"], 0)
        self.assertEqual(len(self.loaded), 1)
        self.assertEqual(self.calls[0].tolist(), [0.25, -0.5])
        self.assertEqual(self.model("release", unload=False).status_code, 200)
        self.assertEqual(self.model().status_code, 200)
        self.assertEqual(len(self.loaded), 1)
        self.assertFalse(self.disposed)

    def test_invalid_pcm_or_claim_preserves_peer(self):
        self.model()
        self.model(lease=self.peer)
        for body in [
            b"",
            b"\0",
            struct.pack("<f", float("nan")),
            struct.pack("<f", float("inf")),
        ]:
            self.assertEqual(self.pcm(body).status_code, 400)
        self.assertEqual(self.pcm(sample_rate=24000).status_code, 400)
        self.assertEqual(self.pcm(lease_id=str(uuid4())).status_code, 400)
        self.assertEqual(self.model("release", unload=True).status_code, 200)
        self.assertEqual(self.app.state.models.leases, {self.peer})
        self.assertFalse(self.disposed)

    def test_other_model_cannot_evict_live_claims_and_idle_cache_expires(self):
        self.model()
        response = self.model(lease=self.peer, backend="mlx-sortformer-4spk-v2-1")
        self.assertEqual(response.status_code, 409)
        self.assertEqual(len(self.loaded), 1)
        with patch("vox_jot_owned_pcm.time.monotonic", return_value=10):
            self.model("release", unload=False)
        with patch("vox_jot_owned_pcm.time.monotonic", return_value=41):
            self.app.state.models.expire()
        self.assertIsNone(self.app.state.models.model)
        self.assertEqual(self.disposed, [True])

    def test_inference_failure_revokes_generation_and_no_transcript_route_exists(self):
        self.model()
        self.fail = True
        self.assertEqual(self.pcm().status_code, 502)
        self.assertFalse(self.app.state.models.streaming)
        self.assertEqual(self.model(lease=self.peer).status_code, 502)
        self.assertEqual(
            self.client.post(
                "/v1/audio/transcriptions/pcm", headers=self.headers
            ).status_code,
            404,
        )


if __name__ == "__main__":
    unittest.main()
