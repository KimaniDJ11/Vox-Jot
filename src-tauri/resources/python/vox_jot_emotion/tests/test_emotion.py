import copy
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
from vox_jot_emotion import LABELS, MODEL_ID, PROTOCOL
from vox_jot_emotion.app import create_app
from vox_jot_emotion.model import EmotionClassifier, clean_label, load_model


def record():
    labels = sorted(LABELS)
    return {"labels": ["中文/" + label for label in labels] + ["<unk>"],
            "scores": [0.8 if label == "neutral" else 0.02 for label in labels] + [0.06]}


class AlgorithmTests(unittest.TestCase):
    def test_pcm_algorithm_keeps_every_class_discards_unknown_and_never_writes_audio(self):
        calls = []
        model = SimpleNamespace(generate=lambda audio, **options: calls.append((audio, options)) or [record()])
        audio = object()
        result = EmotionClassifier(model).classify(audio)
        self.assertIs(calls[0][0], audio)
        self.assertEqual(calls[0][1], {"granularity": "utterance", "extract_embedding": False})
        self.assertEqual({score["label"] for score in result["scores"]}, LABELS)
        self.assertEqual((result["source_model_id"], result["top_label"], result["top_score"]), (MODEL_ID, "neutral", 0.8))
        self.assertEqual(clean_label(""), "unknown")
        self.assertEqual(clean_label("<unk>"), "unknown")

    def test_empty_partial_duplicate_and_invalid_scores_fail(self):
        cases = [[], [record(), record()]]
        for change in ["short", "duplicate", "unknown", "nan", "infinite", "negative", "over_one"]:
            value = copy.deepcopy(record())
            if change == "short": value["scores"].pop()
            elif change == "duplicate": value["labels"][0] = value["labels"][1]
            elif change == "unknown": value["labels"][0] = "<unk>"
            else: value["scores"][0] = {"nan": float("nan"), "infinite": float("inf"), "negative": -0.1, "over_one": 1.1}[change]
            cases.append([value])
        for result in cases:
            with self.subTest(result=result), self.assertRaises(ValueError):
                EmotionClassifier(SimpleNamespace(generate=lambda *a, **k: result)).classify(object())

    def test_alias_relative_and_incomplete_snapshots_fail_before_funasr_import(self):
        with patch("vox_jot_emotion.model.import_guarded_torch") as torch:
            for model, path in [("emotion2vec/emotion2vec_plus_large", "/models"), (MODEL_ID, "relative"), (MODEL_ID, "/missing-emotion")]:
                with self.assertRaises(ValueError): load_model(json.dumps([model, path]))
            torch.assert_not_called()


class LifecycleTests(unittest.TestCase):
    def setUp(self):
        self.loads, self.calls, self.disposals = [], [], []
        self.failure = False
        self.session = RuntimeSession(str(uuid4()), "private-test-token")
        self.headers = {"authorization": "Bearer private-test-token", "x-vox-jot-runtime-session": self.session.session_id}
        self.claim, self.peer = str(uuid4()), str(uuid4())
        self.source = "/models/canonical-emotion"
        def loader(key):
            self.loads.append(key)
            return SimpleNamespace(classify=self.classify)
        self.app = create_app(self.session, loader, lambda: self.disposals.append(True))
        self.app.state.port = 1
        self.client = TestClient(self.app)

    def classify(self, audio):
        self.calls.append(audio.copy())
        if self.failure: raise RuntimeError("CPU inference failed")
        return EmotionClassifier(SimpleNamespace(generate=lambda *a, **k: [record()])).classify(audio)

    def model(self, action="acquire", claim=None, **options):
        return self.client.post("/runtime/models", headers=self.headers,
            json={"action": action, "model": self.source, "backend": MODEL_ID, "lease_id": claim or self.claim, **options})

    def pcm(self, data=None, **options):
        return self.client.post("/v1/audio/emotion/pcm", headers=self.headers,
            content=data if data is not None else struct.pack("<400f", *([0.25] * 400)),
            params={"model": self.source, "backend": MODEL_ID, "lease_id": self.claim, **options})

    def test_authentication_precedes_prepare_and_inference(self):
        for path in ["/runtime/models", "/v1/audio/emotion/pcm"]:
            self.assertEqual(self.client.post(path).status_code, 401)
        self.assertFalse(self.loads)
        self.assertFalse(self.calls)
        self.assertEqual(self.client.post("/runtime/models", headers={**self.headers, "x-vox-jot-runtime-session": str(uuid4())}, json={}).status_code, 401)

    def test_one_warm_model_pcm_scores_and_cached_reclaim(self):
        self.assertEqual(self.model().status_code, 200)
        for _ in range(3):
            response = self.pcm()
            self.assertEqual(response.status_code, 200)
            value = response.json()
            self.assertEqual(value["lease_id"], self.claim)
            self.assertEqual(value["emotion"]["source_model_id"], MODEL_ID)
            self.assertEqual(value["_vox_jot_timing_ms"]["model_load"], 0)
            self.assertEqual(value["_vox_jot_timing_ms"]["temp_wav_write"], 0)
        self.assertEqual(len(self.loads), 1)
        self.assertTrue((self.calls[0] == 0.25).all())
        self.assertTrue(self.model("release").json()["released"])
        self.assertEqual(self.pcm().status_code, 400)
        self.assertEqual(self.model(claim=self.peer).status_code, 200)
        self.assertEqual(len(self.loads), 1)

    def test_idle_expiry_and_explicit_unload_release_model(self):
        self.model()
        self.model("release")
        self.app.state.models.released_at -= 31
        self.app.state.models.expire()
        self.assertIsNone(self.app.state.models.model)
        self.assertEqual(len(self.disposals), 1)
        self.model()
        self.model("release", unload=True)
        self.assertIsNone(self.app.state.models.model)
        self.assertEqual(len(self.loads), 2)

    def test_live_peer_prevents_replacement_and_active_request_prevents_release(self):
        self.model(); self.model(claim=self.peer)
        self.assertEqual(self.model(model="/models/other").status_code, 409)
        models = self.app.state.models
        key = json.dumps([MODEL_ID, self.source], separators=(",", ":"))
        models.begin_stream(key, self.claim)
        self.assertEqual(self.pcm().status_code, 409)
        self.assertEqual(self.model("release").status_code, 409)
        models.end_stream(self.claim)
        self.assertTrue(self.model("release", unload=True).json()["ready"])
        self.assertTrue(self.model("release", claim=self.peer, unload=True).json()["released"])

    def test_short_non_finite_wrong_rate_unknown_backend_and_oversize_pcm_never_run(self):
        self.model()
        for data, options in [(b"", {}), (b"x", {}), (struct.pack("<400f", *([float("nan")] * 400)), {}), (None, {"sample_rate": 48000}), (None, {"backend": "alias"}), (None, {"lease_id": str(uuid4())})]:
            self.assertEqual(self.pcm(data, **options).status_code, 400)
        with patch.dict(PROTOCOL, {"max_pcm_samples": 400}):
            app = create_app(self.session, lambda key: SimpleNamespace(classify=self.classify), lambda: None)
        app.state.port = 1
        client = TestClient(app)
        self.assertEqual(client.post("/runtime/models", headers=self.headers, json={"action": "acquire", "model": self.source, "backend": MODEL_ID, "lease_id": self.claim}).status_code, 200)
        response = client.post("/v1/audio/emotion/pcm", headers=self.headers, params={"model": self.source, "backend": MODEL_ID, "lease_id": self.claim}, content=b"x" * 1604)
        self.assertEqual(response.status_code, 413)
        self.assertFalse(self.calls)

    def test_inference_or_disposal_failure_blocks_readiness_and_cannot_reuse_model(self):
        self.model(); self.failure = True
        self.assertEqual(self.pcm().status_code, 502)
        self.assertEqual(self.model(claim=self.peer).status_code, 502)
        self.assertEqual(self.pcm().status_code, 503)
        self.assertTrue(self.app.state.models.failure)

    def test_unload_failure_never_confirms_release(self):
        self.model()
        self.app.state.models.dispose = lambda: (_ for _ in ()).throw(RuntimeError("cleanup failed"))
        self.assertEqual(self.model("release", unload=True).status_code, 502)
        self.assertTrue(self.app.state.models.failure)


if __name__ == "__main__": unittest.main()
