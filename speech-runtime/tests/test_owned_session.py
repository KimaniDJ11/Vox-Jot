import importlib
import io
import json
import os
import queue
import subprocess
import sys
import tempfile
import threading
import unittest
import urllib.error
import urllib.request
from pathlib import Path
from unittest import mock

from fastapi.testclient import TestClient

from vox_jot_speech.session import MAX_BOOTSTRAP_BYTES, PROTOCOL, SESSION_HEADER, RuntimeSession


class OwnedSessionTest(unittest.TestCase):
    def setUp(self):
        self.session = RuntimeSession("550e8400-e29b-41d4-a716-446655440000", "a" * 64)

    def bootstrap(self, **changes):
        return json.dumps({
            "session_id": self.session.session_id,
            "token": self.session.token,
            "protocol_version": PROTOCOL["protocol_version"],
            **changes,
        }) + "\n"

    def test_private_bootstrap_requires_complete_versioned_identity(self):
        self.assertEqual(RuntimeSession.read_parent(io.StringIO(self.bootstrap())), self.session)
        for invalid in ("", "{}\n", self.bootstrap(protocol_version=0), self.bootstrap(session_id="../outside"),
                        self.bootstrap(token="not-a-credential"), self.bootstrap()[:-1], "x" * (MAX_BOOTSTRAP_BYTES + 1)):
            with self.subTest(size=len(invalid)), self.assertRaises(ValueError):
                RuntimeSession.read_parent(io.StringIO(invalid))

    def test_credentials_do_not_appear_in_identity_or_repr(self):
        self.assertNotIn(self.session.token, repr(self.session))
        self.assertNotIn(self.session.token, json.dumps(self.session.handshake(1234)))

    def test_both_identity_and_secret_are_required_including_unicode_input(self):
        self.assertTrue(self.session.accepts(f"Bearer {self.session.token}", self.session.session_id))
        for authorization, identity in ((None, None), (f"Bearer {self.session.token}", None),
                                        ("Bearer " + "b" * 64, self.session.session_id),
                                        (f"Bearer {self.session.token}", "different"), ("Bearer é", "é")):
            self.assertFalse(self.session.accepts(authorization, identity))

    def test_every_http_surface_rejects_unowned_requests_before_work(self):
        runtime_app = importlib.import_module("vox_jot_speech.app")
        with mock.patch.object(runtime_app.app.state, "session", self.session, create=True):
            client = TestClient(runtime_app.app)
            for method, path in (("GET", "/health"), ("GET", "/runtime/session"), ("GET", "/listen/catalog"),
                                 ("GET", "/listen/voices?provider_id=kokoro"), ("POST", "/listen/prepare"), ("POST", "/listen/cancel-preparation"), ("POST", "/listen/close-job"), ("POST", "/listen/model-access"),
                                 ("POST", "/v1/audio/speech"),
                                 ("POST", "/v1/audio/voice-conversion"), ("GET", "/docs"), ("GET", "/openapi.json")):
                with self.subTest(path=path), mock.patch.object(runtime_app, "discover_model") as discover, mock.patch.object(runtime_app.host, "model_access") as model_access:
                    response = client.request(method, path, json={})
                    self.assertEqual(response.status_code, 401)
                    discover.assert_not_called()
                    model_access.assert_not_called()

    def test_missing_parent_session_fails_closed(self):
        runtime_app = importlib.import_module("vox_jot_speech.app")
        with mock.patch.object(runtime_app.app.state, "session", None, create=True):
            response = TestClient(runtime_app.app).get("/listen/catalog")
        self.assertEqual(response.status_code, 401)

    def test_version_and_capabilities_require_authentication(self):
        runtime_app = importlib.import_module("vox_jot_speech.app")
        headers = {"authorization": f"Bearer {self.session.token}", SESSION_HEADER: self.session.session_id}
        with (
            mock.patch.object(runtime_app.app.state, "session", self.session, create=True),
            mock.patch.object(runtime_app.app.state, "port", 1234, create=True),
        ):
            response = TestClient(runtime_app.app).get("/runtime/session", headers=headers)
        self.assertEqual(response.status_code, 200)
        self.assertEqual(response.json(), self.session.handshake(1234))

    def test_real_server_uses_private_bootstrap_dynamic_port_and_parent_lifetime(self):
        with tempfile.TemporaryDirectory(prefix="vox-jot-owned-runtime-") as temporary:
            env = {**os.environ, "SPEECH_MODEL_STORE": str(Path(temporary) / "models"),
                   "SPEECH_RUNTIME_STATE_DIR": str(Path(temporary) / "state"), "PYTHONUNBUFFERED": "1"}
            process = subprocess.Popen([sys.executable, "-m", "vox_jot_speech.app"], stdin=subprocess.PIPE,
                                       stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, env=env)
            try:
                process.stdin.write(self.bootstrap())
                process.stdin.flush()
                announcement = queue.Queue()
                reader = threading.Thread(target=lambda: announcement.put(process.stdout.readline()), daemon=True)
                reader.start()
                ready = json.loads(announcement.get(timeout=10))
                reader.join(timeout=1)
                self.assertEqual(ready["process_id"], process.pid)
                self.assertEqual(ready["session_id"], self.session.session_id)
                self.assertGreater(ready["port"], 0)
                self.assertEqual(ready["protocol_version"], PROTOCOL["protocol_version"])
                root = f"http://127.0.0.1:{ready['port']}"
                opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
                with self.assertRaises(urllib.error.HTTPError) as rejected:
                    opener.open(root + "/listen/catalog", timeout=5)
                self.assertEqual(rejected.exception.code, 401)
                request = urllib.request.Request(root + "/runtime/session", headers={
                    "authorization": f"Bearer {self.session.token}", SESSION_HEADER: self.session.session_id,
                })
                with opener.open(request, timeout=5) as response:
                    self.assertEqual(json.load(response), ready)
                process.stdin.close()
                self.assertEqual(process.wait(timeout=5), 0)
                with self.assertRaises(urllib.error.URLError):
                    opener.open(request, timeout=0.3)
            finally:
                if process.poll() is None:
                    process.kill()
                process.wait(timeout=5)
                process.stdout.close()
                if not process.stdin.closed:
                    process.stdin.close()
