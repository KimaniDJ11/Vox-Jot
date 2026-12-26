from test_environments import ControlledEnvironment
"""Receipt/worker/cancelled-waiter behavior; controlled acknowledgments, no tensor inference."""
from dataclasses import asdict, replace
import json
from pathlib import Path
import tempfile
import threading
import unittest
from unittest import mock

from vox_jot_speech.jobs import Job
from vox_jot_speech.binding import ModelBinding, RECEIPT_FILE
from vox_jot_speech.config import ENGINE_BY_IDENTITY, RuntimeConfig
from vox_jot_speech.worker_host import WorkerHost, WorkerProcess
from test_profile_requests import authenticated_client, runtime_app, next_preparation_revision
from test_resources import controlled_resources
from vox_jot_speech.resources import validate

class ModelGenerationTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="vox-jot-generation-")
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name).resolve()
        self.spec = ENGINE_BY_IDENTITY[("kokoro", "kokoro-82m-v1.0")]
        self.host = WorkerHost(RuntimeConfig(self.root / "store", self.root / "state", None))
        self.binding = self.install(self.spec, self.root / "store" / "Kokoro", "first")
        process = mock.Mock()
        process.poll.return_value = None
        process.stdin = process.stdout = None
        self.worker = WorkerProcess(process, threading.Lock(), self.host._worker_key(self.spec), binding=self.binding)
        self.host._workers[self.worker.engine] = self.worker
        self.worker.resources = validate("kokoro", controlled_resources("kokoro"))
        self.host._model_states[self.worker.engine] = ("ready", False, process, self.binding)

    def install(self, spec, root, generation):
        for name in spec.layout["required_files"]:
            path = root / spec.layout["checkpoint_dirs"][0] / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(b"structural model fixture")
        for name in spec.layout["required_dirs"]:
            path = root / spec.layout["checkpoint_dirs"][0] / name
            path.mkdir(parents=True, exist_ok=True)
            (path / "voice.pth").write_bytes(b"structural voice fixture")
        (root / RECEIPT_FILE).write_text(json.dumps({"schema": 1, "artifact_id": f"{spec.provider_id}:{spec.model_id}", "generation": generation}))
        return ModelBinding(spec.provider_id, spec.model_id, root, root, generation)

    def spawn(self):
        process = mock.Mock()
        process.poll.return_value = None
        process.stdin = process.stdout = None
        return process

    def payload(self, binding=None):
        return {**{key: str(value) for key, value in asdict(binding or self.binding).items()}, "preparation_revision": next_preparation_revision()}

    def test_same_path_new_receipt_never_adopts_prior_worker_readiness_and_rewarms_once(self):
        replacement = self.install(self.spec, self.binding.model_root, "second")
        self.assertEqual(self.host.model_status(self.spec, replacement)[0], "installed")
        with mock.patch.object(runtime_app, "host", self.host):
            observed = runtime_app.inventory_binding(self.spec, self.binding.model_path)
            self.assertEqual(observed, replacement)
            self.assertEqual(runtime_app.model_readiness(self.spec, self.binding.model_path)[0], "installed")
        with mock.patch.object(self.host, "prepare", return_value=ControlledEnvironment("/app/python")), mock.patch("vox_jot_speech.worker_host.subprocess.Popen", return_value=self.spawn()), mock.patch.object(self.host, "_send", return_value={"ok": True, "resources": controlled_resources("kokoro")}) as send:
            self.host.warm_model(self.spec, replacement)
            self.assertEqual(self.host.model_status(self.spec, replacement)[0], "ready")
            with mock.patch.object(ModelBinding, "validate", side_effect=AssertionError("warm request accessed disk")), mock.patch.object(self.host, "prepare", side_effect=AssertionError("warm request loaded dependencies")):
                self.host.warm_model(self.spec, replacement)
                self.host._execute_model(self.spec, replacement, "synthesize", {"text": "warm"})
            self.assertEqual(send.call_count, 2)
        self.worker.process.terminate.assert_called_once()

    def test_busy_worker_surviving_a_cancelled_waiter_blocks_retirement_without_losing_readiness(self):
        entered, release = threading.Event(), threading.Event()
        failures = []
        def execute():
            try:
                self.host._execute_model(self.spec, self.binding, "synthesize", {"text": "pending"})
            except Exception as error:
                failures.append(error)
        def send(*args, **kwargs):
            entered.set()
            self.assertTrue(release.wait(5))
            return {"ok": True, "resources": controlled_resources("kokoro")}
        with mock.patch.object(self.host, "_send", side_effect=send):
            worker = threading.Thread(target=execute)
            worker.start()
            self.assertTrue(entered.wait(5))
            try:
                with self.assertRaisesRegex(RuntimeError, "still in use"):
                    self.host.model_access(self.spec, self.binding.model_root, 1, "retire")
                self.assertEqual(self.host.model_status(self.spec, self.binding), ("ready", [], True))
                self.assertIsNone(self.host._mutations.get(self.worker.engine, (0, None))[1])
                self.worker.process.terminate.assert_not_called()
            finally:
                release.set()
                worker.join(5)
        self.assertFalse(worker.is_alive())
        self.assertEqual(failures, [])
        self.host.model_access(self.spec, self.binding.model_root, 1, "retire")
        self.assertNotIn(self.worker.engine, self.host._workers)
        with self.assertRaisesRegex(RuntimeError, "retired"):
            self.host._execute_model(self.spec, self.binding, "synthesize", {})

    def test_queued_reader_cannot_dispatch_after_retirement(self):
        entered, release = threading.Event(), threading.Event()
        errors = []
        original = self.host.ensure_worker
        def ensure(*args):
            worker = original(*args)
            entered.set()
            self.assertTrue(release.wait(5))
            return worker
        def execute():
            try:
                self.host._execute_model(self.spec, self.binding, "synthesize", {})
            except Exception as error:
                errors.append(str(error))
        with mock.patch.object(self.host, "ensure_worker", side_effect=ensure), mock.patch.object(self.host, "_send") as send:
            pending = threading.Thread(target=execute)
            pending.start()
            self.assertTrue(entered.wait(5))
            self.host.model_access(self.spec, self.binding.model_root, 1, "retire")
            release.set()
            pending.join(5)
            send.assert_not_called()
        self.assertTrue(any("cancelled" in error for error in errors))
        self.assertNotEqual(self.host.model_status(self.spec, self.binding)[0], "ready")

    def test_retire_restore_preserves_prior_files_and_allows_explicit_preparation_after_failed_mutation(self):
        original = (self.binding.model_root / RECEIPT_FILE).read_bytes()
        with mock.patch.object(runtime_app, "host", self.host):
            client = authenticated_client()
            request = {"action": "retire", "provider_id": self.spec.provider_id, "model_id": self.spec.model_id, "model_root": str(self.binding.model_root), "revision": 1}
            self.assertEqual(client.post("/listen/model-access", json=request).status_code, 200)
            self.assertEqual((self.binding.model_root / RECEIPT_FILE).read_bytes(), original)
            self.assertEqual(client.post("/listen/prepare", json=self.payload()).status_code, 500)
            request["action"] = "restore"
            self.assertEqual(client.post("/listen/model-access", json=request).status_code, 200)
            with mock.patch.object(self.host, "prepare", return_value=ControlledEnvironment("/app/python")), mock.patch("vox_jot_speech.worker_host.subprocess.Popen", return_value=self.spawn()), mock.patch.object(self.host, "_send", return_value={"ok": True, "resources": controlled_resources("kokoro")}):
                self.assertEqual(client.post("/listen/prepare", json=self.payload()).status_code, 200)
        self.assertEqual(self.host.model_status(self.spec, self.binding)[0], "ready")

    def test_late_old_generation_cannot_load_after_commit_even_after_tombstone_is_replaced(self):
        self.host.model_access(self.spec, self.binding.model_root, 1, "retire")
        second = self.install(self.spec, self.binding.model_root, "second")
        self.host.model_access(self.spec, second.model_root, 2, "retire")
        self.host.model_access(self.spec, second.model_root, 2, "commit")
        with mock.patch.object(self.host, "prepare", side_effect=AssertionError("stale generation reached dependency setup")):
            with self.assertRaisesRegex(ValueError, "generation changed"):
                self.host.list_voices(self.spec, self.binding, Job(self.binding))
        self.assertNotEqual(self.host.model_status(self.spec, second)[0], "ready")

    def test_store_or_pair_mismatch_and_missing_binding_cannot_use_a_warm_graph(self):
        wrong_pair = replace(self.binding, provider_id="openvoice")
        with self.assertRaisesRegex(ValueError, "another provider"):
            self.host.ensure_worker(self.spec, wrong_pair)
        with mock.patch.object(runtime_app, "host", self.host):
            client = authenticated_client()
            self.assertEqual(client.post("/listen/prepare", json={"provider_id": self.spec.provider_id, "model_id": self.spec.model_id}).status_code, 422)
            self.assertEqual(client.get("/listen/voices", params={"provider_id": self.spec.provider_id, "model_id": self.spec.model_id}).status_code, 422)
            self.assertEqual(client.post("/v1/audio/speech", json={"input": "hello"}).status_code, 422)
            request = self.payload()
            request["model_generation"] = "unknown"
            self.assertEqual(client.post("/listen/prepare", json=request).status_code, 500)
        self.assertEqual(self.host.model_status(self.spec, self.binding)[0], "ready")

    def test_cold_preparation_of_unrelated_provider_does_not_wait_for_another_models_setup(self):
        self.host._workers.clear()
        self.host._model_states.clear()
        other_spec = ENGINE_BY_IDENTITY[("chatterbox", "chatterbox")]
        other = self.install(other_spec, self.root / "other", "other")
        entered, release = threading.Event(), threading.Event()
        errors = []
        def prepare(spec, root, _preparation):
            if spec == self.spec:
                entered.set()
                self.assertTrue(release.wait(5))
            return ControlledEnvironment("/app/python")
        def warm():
            try:
                self.host.warm_model(self.spec, self.binding)
            except Exception as error:
                errors.append(error)
        with mock.patch.object(self.host, "prepare", side_effect=prepare), mock.patch("vox_jot_speech.worker_host.subprocess.Popen", side_effect=lambda *a, **k: self.spawn()), mock.patch.object(self.host, "_send", side_effect=lambda worker, *a, **k: {"ok": True, "resources": controlled_resources(worker.binding.provider_id)}):
            pending = threading.Thread(target=warm)
            pending.start()
            self.assertTrue(entered.wait(5))
            try:
                self.host.warm_model(other_spec, other)
                self.assertEqual(self.host.model_status(other_spec, other)[0], "ready")
            finally:
                release.set()
                pending.join(5)
        self.assertEqual(errors, [])

    def test_disconnected_or_partial_store_cannot_be_ready_in_inventory(self):
        (self.binding.model_root / self.spec.layout["checkpoint_dirs"][0] / self.spec.layout["required_files"][0]).unlink()
        with mock.patch.object(runtime_app, "host", self.host), mock.patch.object(runtime_app, "config", self.host.config):
            self.assertIsNone(runtime_app.discover_model(self.spec))
            self.assertNotIn(self.spec.model_id, [model["id"] for model in runtime_app.catalog_payload()["models"]])

    def test_late_retirement_after_commit_or_rollback_cannot_close_current_admission(self):
        for action in ("commit", "restore"):
            self.host.model_access(self.spec, self.binding.model_root, 10, action)
            with self.assertRaisesRegex(RuntimeError, "already closed"):
                self.host.model_access(self.spec, self.binding.model_root, 10, "retire")
            with self.assertRaisesRegex(RuntimeError, "stale"):
                self.host.model_access(self.spec, self.binding.model_root, 9, "retire")
            self.assertEqual(self.host.model_status(self.spec, self.binding)[0], "ready")
            self.assertIsNone(self.host._mutations[self.worker.engine][1])

    def test_retirement_after_cache_loss_still_fences_the_actual_destination(self):
        self.host._model_states.clear()  # native inventory need not retain old metadata
        self.host.model_access(self.spec, self.binding.model_root, 1, "retire")
        with self.assertRaisesRegex(RuntimeError, "retired"):
            self.host.list_voices(self.spec, self.binding, Job(self.binding))
        self.host.model_access(self.spec, self.binding.model_root, 1, "commit")
        self.assertIsNone(self.host._mutations[self.worker.engine][1])
