"""Idle ownership with actual child drain and controlled graph acknowledgments.

Virtual maintenance time avoids sleeps. No real provider inference is claimed.
"""
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import unittest
from unittest import mock

from vox_jot_speech.binding import ModelBinding
from vox_jot_speech.config import ENGINE_BY_IDENTITY, ENGINE_SPECS, RuntimeConfig
from vox_jot_speech.preparation import PreparationCancelled
from vox_jot_speech.resources import validate
from vox_jot_speech.worker_host import WorkerHost, WorkerProcess


class IdleLeasesTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory(prefix="vox-jot-idle-")
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name).resolve()
        self.host = WorkerHost(RuntimeConfig(self.root, self.root / "state", None))
        self.addCleanup(self.host.stop)

    def worker(self, spec=None):
        spec = spec or ENGINE_BY_IDENTITY[("kokoro", "kokoro-82m-v1.0")]
        binding = ModelBinding(spec.provider_id, spec.model_id, self.root, self.root, "observed:idle-fixture")
        process = subprocess.Popen(
            [sys.executable, "-c", "import sys; sys.stdin.read()"],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True,
        )
        worker = WorkerProcess(process, threading.Lock(), self.host._worker_key(spec), binding=binding)
        self.host._workers[worker.engine] = worker
        self.host._model_states[worker.engine] = ("ready", False, process, binding)
        # This is a controlled observation port, not a loaded speech model.
        from vox_jot_speech.config import WORKER_RESOURCE_CONTRACT
        requirement = WORKER_RESOURCE_CONTRACT["providers"][spec.provider_id]
        worker.resources = validate(spec.provider_id, {
            "schema_version": 1, "revision": 1, "components": [
                {"component": name, "backend": "cpu", "device_index": None, "evidence": requirement["evidence"]}
                for name in requirement["tts"]
            ],
        })
        return spec, worker

    def test_all_canonical_workers_retire_only_after_a_full_observed_idle_interval(self):
        workers = [self.worker(spec) for spec in ENGINE_SPECS]
        for _spec, worker in workers:
            environment = mock.Mock()
            environment.close.side_effect = lambda child=worker.process: self.assertIsNotNone(child.poll())
            worker.environment = environment
        self.host.expire_idle(100)
        self.host.expire_idle(129.999)
        for _spec, worker in workers:
            self.assertIsNone(worker.process.poll())
            worker.environment.close.assert_not_called()
        self.host.expire_idle(130)
        for spec, worker in workers:
            self.assertTrue(worker.retired)
            self.assertIsNotNone(worker.process.poll())
            self.assertTrue(worker.process.stdin.closed and worker.process.stdout.closed)
            self.assertIsNone(worker.environment)
            self.assertEqual(self.host.model_status(spec, worker.binding)[0], "installed")
        self.assertFalse(self.host._workers)

    def test_cached_warm_and_successful_execution_renew_without_a_clock_or_cold_setup(self):
        spec, worker = self.worker()
        self.host.expire_idle(0)
        with mock.patch("vox_jot_speech.worker_host.time.monotonic", side_effect=AssertionError("warm clock")), \
                mock.patch.object(self.host, "prepare", side_effect=AssertionError("warm setup")), \
                mock.patch.object(self.host, "_send", return_value={"ok": True}) as send:
            self.assertEqual(self.host.warm_model(spec, worker.binding)["worker_id"], worker.worker_id)
            self.assertEqual(self.host._execute_model(spec, worker.binding, "synthesize"), {"ok": True})
        send.assert_called_once()
        self.host.expire_idle(30)
        self.assertIsNone(worker.process.poll())
        self.host.expire_idle(59)
        self.assertIsNone(worker.process.poll())
        self.host.expire_idle(60)
        self.assertTrue(worker.retired)

    def test_failed_or_cancelled_execution_gets_a_fresh_interval_and_honest_status(self):
        spec, worker = self.worker()
        for now, error in [(0, RuntimeError("controlled failure")), (30, PreparationCancelled())]:
            self.host.expire_idle(now)
            with mock.patch.object(self.host, "_send", side_effect=error):
                with self.assertRaises(type(error)):
                    self.host._execute_model(spec, worker.binding, "synthesize")
            self.assertEqual(self.host.model_status(spec, worker.binding)[0], "installed" if isinstance(error, PreparationCancelled) else "failed")
            self.host.expire_idle(now + 30)
            self.assertIsNone(worker.process.poll())
        self.host.expire_idle(89)
        self.assertIsNone(worker.process.poll())
        self.host.expire_idle(90)
        self.assertTrue(worker.retired)

    def test_active_execution_resets_deadline_and_never_blocks_the_watcher(self):
        _spec, worker = self.worker()
        self.host.expire_idle(0)
        with worker.lock:
            self.host.expire_idle(30)
            self.assertIsNone(worker.process.poll())
        self.host.expire_idle(31)
        self.host.expire_idle(60)
        self.assertIsNone(worker.process.poll())
        self.host.expire_idle(61)
        self.assertTrue(worker.retired)

    def test_active_preparation_resets_deadline_on_an_independent_thread(self):
        _spec, worker = self.worker()
        entered, release = threading.Event(), threading.Event()
        def prepare():
            with self.host._model_locks[worker.engine]:
                entered.set()
                if not release.wait(5):
                    raise AssertionError("controlled preparation not released")
        self.host.expire_idle(0)
        with ThreadPoolExecutor(max_workers=1) as pool:
            future = pool.submit(prepare)
            try:
                self.assertTrue(entered.wait(2))
                self.host.expire_idle(30)
                self.assertIsNone(worker.process.poll())
            finally:
                release.set()
            future.result(timeout=2)
        self.host.expire_idle(31)
        self.host.expire_idle(60)
        self.assertIsNone(worker.process.poll())
        self.host.expire_idle(61)
        self.assertTrue(worker.retired)

    def test_failed_drain_keeps_environment_and_worker_and_backs_off_without_skipping_peers(self):
        spec, worker = self.worker()
        _peer_spec, peer = self.worker(ENGINE_BY_IDENTITY[("vibevoice", "vibevoice-realtime-0-5b")])
        environment = worker.environment = mock.Mock()
        terminate = self.host._terminate_process
        def failure(process):
            if process is worker.process:
                raise RuntimeError("controlled unreaped process")
            return terminate(process)
        self.host.expire_idle(0)
        with mock.patch.object(self.host, "_terminate_process", side_effect=failure) as stop:
            self.host.expire_idle(30)
            self.assertEqual(stop.call_count, 2)
            self.host.expire_idle(31)
            self.assertEqual(stop.call_count, 2)
            self.host.expire_idle(60)
            self.assertEqual(stop.call_count, 3)
        self.assertTrue(peer.retired)
        self.assertIs(self.host._workers[worker.engine], worker)
        self.assertTrue(worker.drain_failed)
        self.assertEqual(self.host.model_status(spec, worker.binding)[0], "failed")
        environment.close.assert_not_called()
        self.host.expire_idle(90)
        self.assertTrue(worker.retired)
        environment.close.assert_called_once()

    def test_stale_watcher_snapshot_cannot_retire_a_replacement_worker(self):
        spec, old = self.worker()
        self.host.expire_idle(0)
        _spec, new = self.worker(spec)
        self.host._workers[old.engine] = old
        gate = mock.Mock()
        def replace(**_kwargs):
            self.host._workers[old.engine] = new
            return True
        gate.acquire.side_effect = replace
        self.host._model_locks[old.engine] = gate
        try:
            self.host.expire_idle(30)
            self.assertIs(self.host._workers[old.engine], new)
            self.assertIsNone(old.process.poll())
            self.assertIsNone(new.process.poll())
        finally:
            self.host._drop_worker(old)

    def test_slow_idle_drain_does_not_block_an_unrelated_cached_graph(self):
        _spec, worker = self.worker()
        peer_spec, peer = self.worker(ENGINE_BY_IDENTITY[("vibevoice", "vibevoice-realtime-0-5b")])
        self.host.expire_idle(0)
        # The peer remains young; the watcher only drains the older worker.
        peer.idle_since = 20
        entered, release = threading.Event(), threading.Event()
        terminate = self.host._terminate_process
        def delayed(process):
            if process is worker.process:
                entered.set()
                if not release.wait(5):
                    raise AssertionError("controlled drain not released")
            return terminate(process)
        with mock.patch.object(self.host, "_terminate_process", side_effect=delayed), ThreadPoolExecutor(max_workers=2) as pool:
            drain = pool.submit(self.host.expire_idle, 30)
            try:
                self.assertTrue(entered.wait(2))
                ready = pool.submit(self.host.warm_model, peer_spec, peer.binding)
                self.assertEqual(ready.result(timeout=2)["worker_id"], peer.worker_id)
                self.assertFalse(drain.done())
            finally:
                release.set()
            drain.result(timeout=2)
        self.assertTrue(worker.retired)
        self.assertIsNone(peer.process.poll())


if __name__ == "__main__":
    unittest.main()
