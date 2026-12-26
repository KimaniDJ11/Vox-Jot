import io
import json
from pathlib import Path
import sys
import time
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch
from uuid import uuid4
import wave

ROOT = Path(__file__).resolve().parents[5]
sys.path.insert(0, str(ROOT / "speech-runtime"))
sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from fastapi.testclient import TestClient
from vox_jot_speech.session import RuntimeSession
from vox_jot_mlx_tts.app import create_app, WarmModels
from vox_jot_mlx_tts.loader import PreparedModel
from vox_jot_mlx_tts.options import GenerationOptions
from vox_jot_mlx_tts.render import encode_wav


class BindingFixtures(unittest.TestCase):
    def setUp(self):
        self.files = tempfile.TemporaryDirectory()
        self.addCleanup(self.files.cleanup)
        self.bindings = {}
        for name in ["one", "two"]:
            root = (Path(self.files.name) / name).resolve()
            root.mkdir()
            (root / "config.json").write_text("{}")
            (root / "model.safetensors").write_text("structural fixture")
            self.bindings[name] = dict(artifact_id="mlx_fixture:" + name, model_root=str(root), model_path=str(root), model_generation="observed:" + str(uuid4()))

    def source(self, name):
        return self.bindings[name]["model_path"]

    def binding(self, name):
        return dict(self.bindings[name])

    def acquire(self, models, name, lease, dependencies=None):
        return models.acquire(self.source(name), lease, dependencies, self.binding(name))


class WarmLeaseTests(BindingFixtures):
    def test_invalid_replacement_does_not_dispose_the_released_cached_model(self):
        loaded, disposed = [], []
        models = WarmModels(
            lambda source: loaded.append(source) or object(),
            lambda: disposed.append(True),
        )
        lease = str(uuid4())
        self.acquire(models, "one", lease, "store")
        models.release(lease)
        with self.assertRaises(ValueError):
            self.acquire(models, "two", "not-a-claim", "store")
        self.assertEqual((loaded, disposed, models.source), ([self.source("one")], [], self.source("one")))

    def test_claim_limit_cannot_publish_an_unbounded_owner_set(self):
        models = WarmModels(lambda _: object(), lambda: None)
        for _ in range(models.MAX_LEASES):
            self.acquire(models, "one", str(uuid4()))
        with self.assertRaises(RuntimeError):
            self.acquire(models, "one", str(uuid4()))
        self.assertEqual(len(models.leases), models.MAX_LEASES)

    def test_chunks_and_released_claims_reuse_one_model_until_idle_expiry(self):
        loaded, disposed = [], []
        models = WarmModels(
            lambda source: loaded.append(source) or object(),
            lambda: disposed.append(True),
            idle=0.01,
        )
        first, second = str(uuid4()), str(uuid4())
        self.acquire(models, "one", first)
        self.acquire(models, "one", second)
        models.release(first)
        self.assertIsNotNone(models.require(self.source("one"), second))
        models.release(second)
        self.acquire(models, "one", first)
        self.assertEqual(loaded, [self.source("one")])
        models.release(first)
        time.sleep(0.015)
        models.expire()
        self.assertIsNone(models.model)
        self.assertEqual(disposed, [True])
        self.acquire(models, "one", second)
        self.assertEqual(loaded, [self.source("one"), self.source("one")])

    def test_other_model_or_dependency_store_cannot_evict_a_claim(self):
        models = WarmModels(lambda _: object(), lambda: None)
        lease = str(uuid4())
        self.acquire(models, "one", lease, "store-a")
        with self.assertRaises(RuntimeError):
            self.acquire(models, "two", str(uuid4()), "store-a")
        with self.assertRaises(RuntimeError):
            self.acquire(models, "one", str(uuid4()), "store-b")
        self.assertIsNotNone(models.require(self.source("one"), lease))
        models.release(lease)
        self.acquire(models, "two", str(uuid4()), "store-b")
        self.assertEqual(models.source, self.source("two"))

    def test_failed_idle_disposal_cannot_become_ready(self):
        def fail():
            raise RuntimeError("GPU cleanup failed")

        models = WarmModels(lambda _: object(), fail, idle=0)
        lease = str(uuid4())
        self.acquire(models, "one", lease)
        models.release(lease)
        with self.assertRaises(RuntimeError):
            models.expire()
        with self.assertRaises(RuntimeError):
            self.acquire(models, "one", str(uuid4()))


class HttpTests(BindingFixtures):
    def test_invalid_json_and_request_shapes_are_honest_client_errors(self):
        for path in ["/runtime/models", "/runtime/model-access", "/tts/voices", "/tts/synthesize"]:
            for data in [b"{", b"[]", b"null", b"\xff"]:
                with self.subTest(path=path, data=data):
                    response = self.client.post(
                        path, headers=self.headers, content=data
                    )
                    self.assertEqual(response.status_code, 400)
        self.assertFalse(self.loads)

    def test_control_payloads_are_bounded_before_preparation(self):
        for path, maximum in [
            ("/runtime/models", 24576),
            ("/tts/voices", 8192),
            ("/tts/synthesize", 262144),
        ]:
            with self.subTest(path=path):
                response = self.client.post(
                    path, headers=self.headers, content=b" " * (maximum + 1)
                )
                self.assertEqual(response.status_code, 413)
        self.assertFalse(self.loads)

    def test_rejected_duplicate_generation_cannot_end_the_existing_claim(self):
        lease = self.claim()
        self.app.state.models.begin_stream(self.source("one"), lease)
        response = self.client.post(
            "/tts/synthesize",
            headers=self.headers,
            json={"model": self.source("one"), "binding": self.binding("one"), "lease_id": lease, "options": {"text": "spoken"}},
        )
        self.assertEqual(response.status_code, 400)
        self.assertTrue(self.app.state.models.streaming)
        self.app.state.models.end_stream(lease)

    def test_generation_failure_revokes_readiness_and_requests_owned_shutdown(self):
        def fail(*args):
            raise RuntimeError("GPU generation failed")

        stopped = []
        app = create_app(
            self.session,
            loader=lambda *args: object(),
            dispose=lambda: None,
            synthesize=fail,
        )
        app.state.stop_failed_runtime = lambda: stopped.append(True)
        with TestClient(app) as client:
            lease = str(uuid4())
            self.assertEqual(
                client.post(
                    "/runtime/models",
                    headers=self.headers,
                    json={"action": "acquire", "model": self.source("one"), "binding": self.binding("one"), "lease_id": lease},
                ).status_code,
                200,
            )
            response = client.post(
                "/tts/synthesize",
                headers=self.headers,
                json={"model": self.source("one"), "binding": self.binding("one"), "lease_id": lease, "options": {"text": "spoken"}},
            )
            self.assertEqual(response.status_code, 502)
            with self.assertRaises(RuntimeError):
                app.state.models.require(self.source("one"), lease)
            self.assertEqual(stopped, [True])

    def test_failed_preparation_never_publishes_readiness_or_a_claim(self):
        def fail(*args):
            raise FileNotFoundError("missing dependency")

        app = create_app(self.session, loader=fail, dispose=lambda: None)
        with TestClient(app) as client:
            response = client.post(
                "/runtime/models",
                headers=self.headers,
                json={"action": "acquire", "model": self.source("one"), "binding": self.binding("one"), "lease_id": str(uuid4())},
            )
            self.assertEqual(response.status_code, 409)
            self.assertIsNone(app.state.models.model)
            self.assertFalse(app.state.models.leases)
            self.assertIsNotNone(app.state.models.failure)

    def setUp(self):
        super().setUp()
        self.loads = []
        self.session = RuntimeSession(str(uuid4()), "a" * 64)
        self.headers = {
            "authorization": "Bearer " + self.session.token,
            "x-vox-jot-runtime-session": self.session.session_id,
        }

        def load(source, dependencies):
            self.loads.append((source, dependencies))
            return PreparedModel(SimpleNamespace(voices={"actual": None}), "fake", {})

        self.app = create_app(
            self.session,
            loader=load,
            dispose=lambda: None,
            synthesize=lambda model, options: encode_wav([0.1, -0.2, 0.3], 24000),
        )
        self.app.state.port = 41234
        self.client = TestClient(self.app)
        self.client.__enter__()

    def tearDown(self):
        self.client.__exit__(None, None, None)

    def claim(self):
        lease = str(uuid4())
        response = self.client.post(
            "/runtime/models",
            headers=self.headers,
            json={
                "action": "acquire",
                "model": self.source("one"), "binding": self.binding("one"),
                "lease_id": lease,
                "dependencies_root": "store",
            },
        )
        self.assertEqual(response.status_code, 200)
        return lease

    def test_auth_before_unknown_routes_controls_and_payload_access(self):
        for path in ["/runtime/session", "/runtime/model-access", "/tts/voices", "/missing"]:
            self.assertEqual(self.client.get(path).status_code, 401)
        self.assertEqual(
            self.client.post("/runtime/models", json={"action": "acquire"}).status_code,
            401,
        )
        self.assertFalse(self.loads)
        state = self.client.get("/runtime/session", headers=self.headers).json()
        self.assertEqual(state["adapter"], "vox-jot-mlx-tts")
        self.assertNotIn(self.session.token, json.dumps(state))

    def test_actual_inventory_and_two_decodable_chunks_share_preparation(self):
        lease = self.claim()
        response = self.client.post(
            "/tts/voices",
            headers=self.headers,
            json={"model": self.source("one"), "binding": self.binding("one"), "lease_id": lease},
        )
        self.assertEqual(response.json()["voices"], ["actual"])
        for _ in range(2):
            response = self.client.post(
                "/tts/synthesize",
                headers=self.headers,
                json={
                    "model": self.source("one"), "binding": self.binding("one"),
                    "lease_id": lease,
                    "options": {"text": "spoken", "voice": "actual"},
                },
            )
            self.assertEqual(response.status_code, 200)
            with wave.open(io.BytesIO(response.content), "rb") as reader:
                self.assertEqual(reader.getnframes(), 3)
                self.assertEqual(reader.getframerate(), 24000)
        self.assertEqual(self.loads, [(self.source("one"), "store")])
        self.assertFalse(self.app.state.models.streaming)

    def test_stale_claim_and_unknown_controls_fail_without_model_load(self):
        response = self.client.post(
            "/tts/synthesize",
            headers=self.headers,
            json={
                "model": self.source("one"), "binding": self.binding("one"),
                "lease_id": str(uuid4()),
                "options": {"text": "spoken"},
            },
        )
        self.assertEqual(response.status_code, 400)
        self.assertFalse(self.loads)
        lease = self.claim()
        response = self.client.post(
            "/tts/synthesize",
            headers=self.headers,
            json={
                "model": self.source("one"), "binding": self.binding("one"),
                "lease_id": lease,
                "options": {"text": "spoken", "hidden_knob": True},
            },
        )
        self.assertEqual(response.status_code, 400)
        self.assertFalse(self.app.state.models.streaming)
        self.assertIsNotNone(self.app.state.models.require(self.source("one"), lease))


class OutputTests(unittest.TestCase):
    def test_voxcpm2_configuration_has_one_owner_without_mutating_cached_input(self):
        from copy import deepcopy
        from vox_jot_mlx_tts.models.voxcpm2 import ModelArgs

        source = {
            "lm_config": {
                "kv_channels": 128,
                "rope_scaling": {
                    "type": "longrope",
                    "long_factor": [2.0],
                    "short_factor": [1.0],
                },
            },
            "encoder_config": {"kv_channels": 64},
            "dit_config": {
                "kv_channels": 128,
                "mean_mode": True,
                "cfm_config": {"sigma_min": 0.001},
            },
            "audio_vae_config": {
                "sample_rate": 16000,
                "out_sample_rate": 48000,
                "depthwise": False,
            },
            "model_path": "/owned/local/model",
        }
        previous = deepcopy(source)
        args = ModelArgs.from_dict(source)
        self.assertEqual(source, previous)
        self.assertEqual(
            (
                args.lm_config.kv_channels,
                args.encoder_config.kv_channels,
                args.dit_config.kv_channels,
            ),
            (128, 64, 128),
        )
        self.assertEqual(
            (args.audio_vae_config.sample_rate, args.audio_vae_config.out_sample_rate),
            (16000, 48000),
        )
        self.assertTrue(args.dit_config.mean_mode)
        self.assertEqual(args.model_path, "/owned/local/model")

    def test_owned_codec_is_not_quantized_or_validated_as_language_model_weights(self):
        import mlx.nn as nn
        from mlx.utils import tree_flatten
        from vox_jot_mlx_tts.models import llama, qwen3

        for architecture in [llama, qwen3]:
            with self.subTest(architecture=architecture.__name__):
                config = architecture.ModelConfig.from_dict(
                    {
                        "model_type": "llama",
                        "hidden_size": 8,
                        "intermediate_size": 16,
                        "num_hidden_layers": 1,
                        "num_attention_heads": 2,
                        "num_key_value_heads": 2,
                        "vocab_size": 64,
                        "head_dim": 4,
                        "rms_norm_eps": 1e-5,
                        "max_position_embeddings": 128,
                        "rope_theta": 10000,
                        "tie_word_embeddings": False,
                    }
                )
                codec = nn.Linear(2, 2)
                with (
                    patch.object(architecture, "load_snac", return_value=codec),
                    patch(
                        "transformers.AutoTokenizer.from_pretrained",
                        return_value=object(),
                    ),
                ):
                    model = architecture.Model(config)
                self.assertIs(model.codec, codec)
                weights = tree_flatten(model.parameters())
                self.assertTrue(weights)
                self.assertFalse(
                    any("codec" in key or "resource" in key for key, _ in weights)
                )
                model.load_weights(weights, strict=True)

    def test_output_limit_is_checked_before_quantizing_a_large_audio_array(self):
        import numpy as np

        audio = np.broadcast_to(np.array([0.1]), (34 * 1024 * 1024,))
        with self.assertRaisesRegex(ValueError, "output limit"):
            encode_wav(audio, 192000)

    def test_owned_wave_has_valid_size_and_preserves_channels_and_sample_rate(self):
        data = encode_wav([[0.5, -0.5], [0.25, -0.25]], 48000)
        self.assertEqual(int.from_bytes(data[4:8], "little") + 8, len(data))
        with wave.open(io.BytesIO(data), "rb") as reader:
            self.assertEqual(
                (reader.getnchannels(), reader.getnframes(), reader.getframerate()),
                (2, 2, 48000),
            )

    def test_invalid_empty_nonfinite_silent_and_wrong_shapes_are_rejected(self):
        for audio in [[], [0, 0], [float("nan")], [[[0.1]]], [1e-20]]:
            with self.subTest(audio=audio), self.assertRaises(ValueError):
                encode_wav(audio, 24000)

    def test_controls_reject_unbounded_numeric_unknown_and_noninteger_values(self):
        for controls in [
            {"speed": 0},
            {"temperature": float("nan")},
            {"max_tokens": 99999},
            {"max_tokens": 12.5},
            {"top_k": True},
            {"top_k": 501},
            {"arbitrary": 1},
        ]:
            with self.subTest(controls=controls), self.assertRaises(ValueError):
                GenerationOptions.from_request("one", {"text": "spoken", **controls})

    def test_required_controls_cannot_be_null_or_text_nonstring(self):
        for key in [
            "text",
            "lang_code",
            "speed",
            "temperature",
            "repetition_penalty",
            "max_tokens",
        ]:
            with self.subTest(key=key), self.assertRaises(ValueError):
                GenerationOptions.from_request("one", {"text": "spoken", key: None})

    def test_owned_graph_imports_do_not_fetch_a_codec_or_patch_upstream_classes(self):
        import importlib
        from mlx_audio.codec.models.snac import SNAC
        from mlx_audio.tts.models.voxcpm import minicpm as upstream

        original = upstream.MiniCPMModel.__init__
        with patch.object(
            SNAC, "from_pretrained", side_effect=AssertionError("unexpected download")
        ):
            for module in ["llama", "qwen3", "voxcpm2.model", "kugel", "zonos2"]:
                importlib.import_module("vox_jot_mlx_tts.models." + module)
        self.assertIs(upstream.MiniCPMModel.__init__, original)


if __name__ == "__main__":
    unittest.main()
