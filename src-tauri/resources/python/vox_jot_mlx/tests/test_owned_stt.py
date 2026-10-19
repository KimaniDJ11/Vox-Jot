import ast
import base64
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
from starlette.websockets import WebSocketDisconnect
from runtime.session import RuntimeSession
from vox_jot_mlx.app import create_app, PROTOCOL
from vox_jot_mlx.leases import ModelLeases
from vox_jot_mlx.transcription import MlxModel


class ModelLeaseTests(unittest.TestCase):
    def test_shared_claims_never_evict_another_live_engine(self):
        loads, disposals = [], []
        leases = ModelLeases(
            lambda source: loads.append(source) or object(),
            lambda: disposals.append(True),
        )
        first, second = str(uuid4()), str(uuid4())
        leases.acquire("one", first)
        leases.acquire("one", second)
        leases.acquire("one", first)
        self.assertEqual(loads, ["one"])
        with self.assertRaises(RuntimeError):
            leases.acquire("two", str(uuid4()))
        leases.release(first)
        self.assertIsNotNone(leases.require("one", second))
        leases.release(first)  # A duplicate completion cannot release a peer.
        self.assertFalse(disposals)
        leases.release(second)
        self.assertEqual(disposals, [True])
        leases.acquire("two", first)
        with self.assertRaises(ValueError):
            leases.require("one", second)

    def test_failed_creation_is_not_ready_and_can_retry(self):
        disposed = []
        loader = lambda _: (_ for _ in ()).throw(RuntimeError("load failed"))
        leases = ModelLeases(loader, lambda: disposed.append(True))
        lease = str(uuid4())
        with self.assertRaises(RuntimeError):
            leases.acquire("one", lease)
        self.assertIsNone(leases.model)
        self.assertFalse(leases.leases)
        self.assertEqual(disposed, [True])
        leases.loader = lambda _: object()
        leases.acquire("one", lease)
        self.assertIsNotNone(leases.require("one", lease))

    def test_bounded_claims_and_invalid_ids(self):
        leases = ModelLeases(lambda _: object(), lambda: None)
        for _ in range(leases.MAX_LEASES):
            leases.acquire("one", str(uuid4()))
        with self.assertRaises(RuntimeError):
            leases.acquire("one", str(uuid4()))
        for invalid in [None, "", "../model", str(uuid4()).upper()]:
            with self.assertRaises(ValueError):
                leases.release(invalid)

    def test_failed_creation_cleanup_or_final_disposal_revokes_readiness(self):
        def failed_disposal():
            raise RuntimeError("GPU cleanup failed")

        for fails_loading in [True, False]:
            with self.subTest(fails_loading=fails_loading):

                def loader(_):
                    if fails_loading:
                        raise ValueError("invalid weights")
                    return object()

                leases = ModelLeases(loader, failed_disposal)
                lease = str(uuid4())
                with self.assertRaisesRegex(RuntimeError, "did not release"):
                    leases.acquire("one", lease)
                    leases.release(lease)
                self.assertIsNone(leases.model)
                self.assertFalse(leases.leases)
                with self.assertRaisesRegex(RuntimeError, "did not release"):
                    leases.acquire("another", str(uuid4()))

    def test_stream_owns_only_its_claim_and_stale_completion_cannot_end_it(self):
        leases = ModelLeases(lambda _: object(), lambda: None)
        first, peer = str(uuid4()), str(uuid4())
        leases.acquire("one", first)
        leases.acquire("one", peer)
        leases.begin_stream("one", first)
        leases.release(peer)
        self.assertEqual(leases.leases, {first})
        leases.end_stream(peer)
        self.assertTrue(leases.streaming)
        with self.assertRaises(RuntimeError):
            leases.release(first)
        leases.end_stream(first)
        leases.release(first)
        self.assertIsNone(leases.model)


class OwnedSttHttpTests(unittest.TestCase):
    def setUp(self):
        self.loads, self.disposals = [], []
        self.session = RuntimeSession(str(uuid4()), "a" * 64)
        self.headers = {
            "authorization": "Bearer " + self.session.token,
            "x-vox-jot-runtime-session": self.session.session_id,
        }
        self.app = create_app(
            self.session,
            lambda source: self.loads.append(source) or MlxModel(object()),
            lambda: self.disposals.append(True),
            drain=lambda _: None,
        )
        self.app.state.port = 41234
        self.client = TestClient(self.app)
        self.client.__enter__()

    def tearDown(self):
        self.client.__exit__(None, None, None)

    def acquire(self, model="one", lease=None):
        lease = lease or str(uuid4())
        response = self.client.post(
            "/runtime/models",
            headers=self.headers,
            json={
                "action": "acquire",
                "model": model,
                "backend": "mlx",
                "lease_id": lease,
            },
        )
        self.assertEqual(response.status_code, 200, response.text)
        return lease

    def test_auth_precedes_all_normal_unknown_error_and_upgrade_paths(self):
        for path in ["/runtime/session", "/v1/models", "/missing"]:
            self.assertEqual(self.client.get(path).status_code, 401)
        self.assertEqual(
            self.client.post("/runtime/models", json={"action": "acquire"}).status_code,
            401,
        )
        for wrong in [
            {"authorization": "Bearer " + self.session.token},
            {**self.headers, "x-vox-jot-runtime-session": str(uuid4())},
        ]:
            self.assertEqual(
                self.client.get("/runtime/session", headers=wrong).status_code, 401
            )
        with self.assertRaises(WebSocketDisconnect) as rejected:
            with self.client.websocket_connect("/v1/realtime?model=one"):
                pass
        self.assertEqual(rejected.exception.code, 1008)
        self.assertFalse(self.loads)
        identity = self.client.get("/runtime/session", headers=self.headers).json()
        self.assertEqual(identity["adapter"], PROTOCOL["adapter"])
        self.assertNotIn(self.session.token, json.dumps(identity))

    def test_pcm_requires_a_current_lease_and_has_no_cold_load_fallback(self):
        first = self.acquire()
        payload = struct.pack("<f", 0.1)
        params = {"model": "one", "backend": "mlx", "lease_id": first}
        with patch(
            "vox_jot_mlx.transcription.MlxModel.transcribe",
            return_value={"text": "ready", "segments": []},
        ) as generate:
            result = self.client.post(
                "/v1/audio/transcriptions/pcm",
                headers=self.headers,
                params=params,
                content=payload,
            )
            self.assertEqual(result.json()["text"], "ready")
            self.assertEqual(result.json()["lease_id"], first)
            self.assertNotIn("segments", result.json())
            self.assertEqual(generate.call_count, 1)
            self.client.post(
                "/runtime/models",
                headers=self.headers,
                json={"action": "release", "lease_id": first},
            )
            stale = self.client.post(
                "/v1/audio/transcriptions/pcm",
                headers=self.headers,
                params=params,
                content=payload,
            )
            self.assertEqual(stale.status_code, 400)
            self.assertEqual(generate.call_count, 1)
        self.assertEqual(self.loads, ["one"])

    def test_bounded_pcm_controls_errors_and_retryable_model_replacement(self):
        lease = self.acquire()
        for payload in [b"", b"abc"]:
            response = self.client.post(
                "/v1/audio/transcriptions/pcm",
                headers=self.headers,
                params={"model": "one", "backend": "mlx", "lease_id": lease},
                content=payload,
            )
            self.assertEqual(response.status_code, 400)
        bad_rate = self.client.post(
            "/v1/audio/transcriptions/pcm",
            headers=self.headers,
            params={
                "model": "one",
                "backend": "mlx",
                "lease_id": lease,
                "sample_rate": 0,
            },
            content=b"1234",
        )
        self.assertEqual(bad_rate.status_code, 400)
        too_large = self.client.post(
            "/runtime/models",
            headers={**self.headers, "content-length": "9000"},
            content=b"{}",
        )
        self.assertEqual(too_large.status_code, 413)
        conflict = self.client.post(
            "/runtime/models",
            headers=self.headers,
            json={
                "action": "acquire",
                "model": "two",
                "backend": "mlx",
                "lease_id": str(uuid4()),
            },
        )
        self.assertEqual(conflict.status_code, 409)
        self.client.post(
            "/runtime/models",
            headers=self.headers,
            json={"action": "release", "lease_id": lease, "unload": True},
        )
        self.acquire("two")
        self.assertEqual(self.loads, ["one", "two"])

    def test_stream_cancel_and_completion_release_only_the_decoder(self):
        streams = []

        class Stream:
            input_sample_rate = 16000
            done = False

            def feed(self, samples):
                self.samples = samples

            def step(self, max_decode_tokens):
                if getattr(self, "samples", None) is not None:
                    self.samples = None
                    return ["spoken"]
                return []

            def close(self):
                self.done = True

        def make_stream(**kwargs):
            stream = Stream()
            streams.append(stream)
            return stream

        self.app.state.models.loader = lambda _: MlxModel(
            SimpleNamespace(create_streaming_session=make_stream)
        )
        lease = self.acquire()
        path = f"/v1/realtime?model=one&backend=mlx&lease_id={lease}"
        with self.client.websocket_connect(path, headers=self.headers) as socket:
            self.assertEqual(socket.receive_json()["type"], "session.created")
            socket.send_json(
                {
                    "type": "input_audio_buffer.append",
                    "audio": base64.b64encode(struct.pack("<h", 1000)).decode(),
                }
            )
            self.assertEqual(socket.receive_json()["delta"], "spoken")
            release = self.client.post(
                "/runtime/models",
                headers=self.headers,
                json={"action": "release", "lease_id": lease, "unload": True},
            )
            self.assertEqual(release.status_code, 409)
            socket.send_json({"type": "input_audio_buffer.commit"})
            done = socket.receive_json()
            self.assertEqual(done["transcript"], "spoken")
            self.assertEqual(done["lease_id"], lease)
        self.assertFalse(self.app.state.models.streaming)
        with self.client.websocket_connect(path, headers=self.headers) as socket:
            self.assertEqual(socket.receive_json()["type"], "session.created")
            socket.send_json({"type": "session.cancel"})
            closed = socket.receive_json()
            self.assertEqual(closed, {"type": "session.closed", "lease_id": lease})
            self.assertFalse(self.app.state.models.streaming)
        self.assertIsNotNone(
            self.app.state.models.require(
                json.dumps(["mlx", "one"], separators=(",", ":")), lease
            )
        )
        with self.client.websocket_connect(path, headers=self.headers) as socket:
            self.assertEqual(socket.receive_json()["type"], "session.created")
        self.assertTrue(streams[-1].done)
        self.assertFalse(self.app.state.models.streaming)

    def test_batch_only_model_is_honestly_rejected_for_persistent_streaming(self):
        lease = self.acquire()
        with self.client.websocket_connect(
            f"/v1/realtime?model=one&backend=mlx&lease_id={lease}", headers=self.headers
        ) as socket:
            result = socket.receive_json()
            self.assertEqual(result["type"], "error")
            self.assertIn("does not support", result["error"]["message"])
        self.assertFalse(self.app.state.models.streaming)

    def test_failed_decoder_cleanup_revokes_readiness_and_requests_owned_shutdown(self):
        stopped = []
        self.app.state.stop_failed_runtime = lambda: stopped.append(True)

        class BrokenStream:
            input_sample_rate = 16000

            def close(self):
                raise RuntimeError("GPU drain failed")

        self.app.state.models.loader = lambda _: MlxModel(
            SimpleNamespace(create_streaming_session=lambda **_: BrokenStream())
        )
        lease = self.acquire()
        with self.client.websocket_connect(
            f"/v1/realtime?model=one&backend=mlx&lease_id={lease}", headers=self.headers
        ) as socket:
            self.assertEqual(socket.receive_json()["type"], "session.created")
        self.assertEqual(stopped, [True])
        with self.assertRaises(RuntimeError):
            self.app.state.models.require(
                json.dumps(["mlx", "one"], separators=(",", ":")), lease
            )
        result = self.client.post(
            "/runtime/models",
            headers=self.headers,
            json={
                "action": "acquire",
                "model": "one",
                "backend": "mlx",
                "lease_id": str(uuid4()),
            },
        )
        self.assertEqual(result.status_code, 502)
        self.assertIn("failed to release", result.json()["detail"])

    def test_failed_model_disposal_requests_owned_shutdown_instead_of_ready(self):
        stopped = []
        self.app.state.stop_failed_runtime = lambda: stopped.append(True)
        lease = self.acquire()

        def broken_disposal():
            raise RuntimeError("GPU cleanup failed")

        with patch.object(self.app.state.models, "dispose", broken_disposal):
            result = self.client.post(
                "/runtime/models",
                headers=self.headers,
                json={"action": "release", "lease_id": lease, "unload": True},
            )
            self.assertEqual(result.status_code, 502)
            self.assertIn("failed to release", result.json()["detail"])
            self.assertEqual(stopped, [True])
            self.assertIsNone(self.app.state.models.model)
            with self.assertRaises(RuntimeError):
                self.app.state.models.require(
                    json.dumps(["mlx", "one"], separators=(",", ":")), lease
                )


class VoxtralStoppingTests(unittest.TestCase):
    def test_owned_eos_configuration_never_mutates_the_tokenizer(self):
        source = Path(__file__).resolve().parents[1] / "voxtral.py"
        function = next(
            node
            for node in ast.parse(source.read_text()).body
            if isinstance(node, ast.FunctionDef) and node.name == "eos_token_ids"
        )
        scope = {}
        exec(
            compile(ast.Module(body=[function], type_ignores=[]), str(source), "exec"),
            scope,
        )

        class CollapsedTokenizer:
            def __getattr__(self, name):
                return 2 if name == "eos_token_ids" else None

        for tokenizer, expected in [
            (SimpleNamespace(eos_token_id=7), (2, 4, 32000)),
            (SimpleNamespace(eos_token_ids=[2, 4]), (2, 4)),
            (SimpleNamespace(eos_token_ids={4, 2}), (2, 4)),
            (SimpleNamespace(), (2, 4, 32000)),
            (CollapsedTokenizer(), (2, 4, 32000)),
        ]:
            before = dict(tokenizer.__dict__)
            self.assertEqual(scope["eos_token_ids"](tokenizer), expected)
            self.assertEqual(tokenizer.__dict__, before)


if __name__ == "__main__":
    unittest.main()
