"""Real child-tree and cancellation behavior, without model/dependency downloads."""
import asyncio
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from unittest import mock

from vox_jot_speech.preparation import Preparation, PreparationCancelled, Preparations
from vox_jot_speech.config import ENGINE_BY_IDENTITY, RuntimeConfig
from vox_jot_speech.binding import ModelBinding
from vox_jot_speech.worker_host import WorkerHost, WorkerProcess
from test_profile_requests import authenticated_client, model_binding_payload, runtime_app


def wait_until(predicate, timeout=5):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if predicate():
            return
        time.sleep(0.005)
    raise AssertionError("Controlled process did not reach its expected state.")


def running(pid):
    if os.name == "nt":
        import ctypes
        kernel = ctypes.WinDLL("kernel32", use_last_error=True)
        kernel.OpenProcess.restype = ctypes.c_void_p
        handle = kernel.OpenProcess(0x1000, False, pid)
        if not handle:
            return False
        code = ctypes.c_ulong()
        kernel.GetExitCodeProcess(ctypes.c_void_p(handle), ctypes.byref(code))
        kernel.CloseHandle(ctypes.c_void_p(handle))
        return code.value == 259
    result = subprocess.run(["ps", "-o", "stat=", "-p", str(pid)], capture_output=True, text=True, check=False)
    return bool(result.stdout.strip()) and not result.stdout.strip().startswith("Z")


TREE = """
import json, os, subprocess, sys, time
from pathlib import Path
child = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(60)'])
Path(sys.argv[1]).write_text(json.dumps({'worker': os.getpid(), 'watchdog': os.getpid(), 'descendant': child.pid}))
time.sleep(60)
"""


class PreparationTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="vox-jot-preparation-")
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.spec = ENGINE_BY_IDENTITY[("kokoro", "kokoro-82m-v1.0")]
        self.host = WorkerHost(RuntimeConfig(self.root, self.root / "state", None))
        self.addCleanup(self.host.stop)

    def test_actual_success_failure_and_probe_keep_one_owner_and_bound_results(self):
        operation = Preparation()
        env = self.host._child_env()
        self.assertEqual(operation.run([sys.executable, "-c", "print('ordinary package output')"], env=env, quiet=True), 0)
        self.assertEqual(operation.run([sys.executable, "-c", "raise SystemExit(7)"], env=env, quiet=True, check=False), 7)
        with self.assertRaises(subprocess.CalledProcessError):
            operation.run([sys.executable, "-c", "raise SystemExit(9)"], env=env, quiet=True)
        operation.finish()
        self.assertTrue(operation.done.is_set())
        self.assertFalse(operation._children)

    def test_module_setup_and_probe_run_in_the_selected_fresh_environment(self):
        operation = Preparation()
        env_dir = self.root / "isolated-python"
        operation.run([sys.executable, "-m", "venv", "--without-pip", str(env_dir)], env=self.host._child_env(), quiet=True)
        python = env_dir / ("Scripts/python.exe" if os.name == "nt" else "bin/python")
        operation.run([str(python), "-c", f"import sys; from pathlib import Path; assert Path(sys.prefix).resolve() == Path({str(env_dir)!r}).resolve()"], env=self.host._child_env(), quiet=True)
        self.assertFalse(operation._children)

    def test_pipe_thread_start_failure_reaps_the_actual_setup_child(self):
        original_start = threading.Thread.start
        for failure_at in (1, 2):
            with self.subTest(failure_at=failure_at):
                operation = Preparation()
                starts = 0
                def start(thread):
                    nonlocal starts
                    starts += 1
                    if starts == failure_at:
                        raise RuntimeError("Injected setup pipe thread failure")
                    return original_start(thread)
                with mock.patch("vox_jot_speech.preparation.threading.Thread.start", new=start):
                    with self.assertRaisesRegex(RuntimeError, "Injected setup"):
                        operation.run([sys.executable, "-c", "pass"], env=self.host._child_env(), quiet=True)
                self.assertFalse(operation._children)
                operation.finish()
                self.assertTrue(operation.done.is_set())

    def test_cancelled_partial_bootstrap_is_discarded_and_retry_uses_a_fresh_generation(self):
        from vox_jot_speech.environments import python_path
        binding = ModelBinding(self.spec.provider_id, self.spec.model_id, self.root, self.root, "observed:setup")
        attempts = []
        def cancelled(command, **kwargs):
            if command[1:3] == ["-m", "venv"]:
                root = Path(command[-1]); python = python_path(root)
                python.parent.mkdir(parents=True, exist_ok=True); python.touch(); attempts.append(root)
            else:
                raise PreparationCancelled()
        with mock.patch.object(Preparation, "run", side_effect=cancelled):
            with self.assertRaises(PreparationCancelled):
                self.host.prepare(self.spec, binding, Preparation())
        self.assertFalse(attempts[0].exists())
        self.assertFalse(list(self.host.environments.root.rglob("active.json")))
        def retry(command, **kwargs):
            if command[1:3] == ["-m", "venv"]:
                root = Path(command[-1]); python = python_path(root)
                python.parent.mkdir(parents=True, exist_ok=True); python.touch(); attempts.append(root)
        with mock.patch.object(Preparation, "run", side_effect=retry):
            lease = self.host.prepare(self.spec, binding, Preparation())
        try:
            self.assertEqual(lease.python, python_path(attempts[1]))
            self.assertNotEqual(attempts[0], attempts[1])
            self.assertTrue((lease.root / "receipt.json").is_file())
        finally:
            lease.close()

    def test_actual_cancel_reaps_watchdog_command_and_descendant_before_ack(self):
        operation = Preparation()
        marker = self.root / "tree.json"
        errors = []
        def run():
            try:
                operation.run([sys.executable, "-c", TREE, str(marker)], env=self.host._child_env(), quiet=True)
            except BaseException as error:
                errors.append(error)
            finally:
                operation.finish()
        thread = threading.Thread(target=run)
        thread.start()
        wait_until(marker.exists)
        pids = json.loads(marker.read_text())
        started = time.monotonic()
        operation.cancelled.set()
        thread.join(5)
        self.assertFalse(thread.is_alive())
        wait_until(lambda: all(not running(pid) for pid in pids.values()))
        self.assertIsInstance(errors[0], PreparationCancelled)
        self.assertTrue(operation.done.is_set())
        self.assertFalse(operation._children)
        print(f"setup_cancel_tree_ms={(time.monotonic()-started)*1000:.3f}")

    def test_adapter_death_closes_private_pipe_and_kills_detached_setup_tree(self):
        marker = self.root / "parent-tree.json"
        code = "from vox_jot_speech.preparation import Preparation; import os,sys; Preparation().run([sys.executable,'-c',sys.argv[1],sys.argv[2]],env=os.environ.copy(),quiet=True)"
        adapter = subprocess.Popen([sys.executable, "-c", code, TREE, str(marker)], env={**os.environ, "PYTHONPATH": str(Path("src-tauri/resources/python").resolve())}, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        try:
            wait_until(marker.exists)
            pids = json.loads(marker.read_text())
            adapter.kill()
            adapter.wait(timeout=5)
            wait_until(lambda: all(not running(pid) for pid in pids.values()))
        finally:
            if adapter.poll() is None:
                adapter.kill()
                adapter.wait(timeout=5)

    def test_timeout_drains_actual_tree_and_remains_retryable(self):
        operation = Preparation()
        marker = self.root / "timeout-tree.json"
        with self.assertRaises(TimeoutError):
            operation.run([sys.executable, "-c", TREE, str(marker)], env=self.host._child_env(), quiet=True, timeout=0.4)
        if marker.exists():
            wait_until(lambda: all(not running(pid) for pid in json.loads(marker.read_text()).values()))
        self.assertFalse(operation._children)
        operation.finish()
        self.assertEqual(Preparation().run([sys.executable, "-c", "pass"], env=self.host._child_env(), quiet=True), 0)

    def test_cancelled_queued_lock_never_enters_or_blocks_an_unrelated_operation(self):
        operation = Preparation()
        lock = threading.Lock()
        lock.acquire()
        errors = []
        def queued():
            try:
                with operation.locked(lock):
                    self.fail("Cancelled queued preparation entered its lock")
            except PreparationCancelled as error:
                errors.append(error)
        thread = threading.Thread(target=queued)
        thread.start()
        operation.cancelled.set()
        independent = threading.Lock()
        with Preparation().locked(independent):
            pass
        thread.join(1)
        lock.release()
        self.assertFalse(thread.is_alive())
        self.assertEqual(len(errors), 1)

    def test_cancel_watermark_fences_late_requests_and_never_cancels_another_operation(self):
        owner = Preparations()
        owner.cancel("kokoro:model", 4)
        with self.assertRaisesRegex(RuntimeError, "stale"):
            with owner.begin("kokoro:model", 4):
                self.fail("late request was admitted")
        with owner.begin("kokoro:model", 5) as newer, owner.begin("vibevoice:model", 1) as other:
            owner.cancel("kokoro:model", 4)
            self.assertFalse(newer.cancelled.is_set() or other.cancelled.is_set())
        owner.stop()
        with self.assertRaisesRegex(RuntimeError, "stopped"):
            with owner.begin("kokoro:model", 6):
                self.fail("stopped owner admitted work")

    def test_cancel_ack_waits_for_exact_operation_drain_and_retains_failed_owners(self):
        owner = Preparations()
        entered, release, acknowledged = threading.Event(), threading.Event(), threading.Event()
        def work():
            with owner.begin("kokoro:model", 1) as operation:
                entered.set()
                release.wait(5)
                self.assertTrue(operation.cancelled.is_set())
        thread = threading.Thread(target=work)
        thread.start()
        self.assertTrue(entered.wait(2))
        cancelling = threading.Thread(target=lambda: (owner.cancel("kokoro:model", 1), acknowledged.set()))
        cancelling.start()
        self.assertFalse(acknowledged.wait(0.05))
        with owner.begin("vibevoice:model", 1):
            pass
        release.set()
        thread.join(2)
        cancelling.join(2)
        self.assertTrue(acknowledged.is_set())
        failed = Preparation()
        failed._children.add(object())
        with self.assertRaisesRegex(RuntimeError, "not drained"):
            failed.finish()
        self.assertFalse(failed.done.is_set())
        with owner._lock:
            owner._active[failed] = ("kokoro:model", 2)
        with self.assertRaisesRegex(RuntimeError, "not drained"):
            with owner.begin("kokoro:other-model", 3):
                self.fail("Unreaped provider child was bypassed")
        with self.assertRaisesRegex(RuntimeError, "not drained"):
            owner.cancel("kokoro:model", 2, timeout=0.01)

    def test_endpoint_cancellation_drains_real_setup_and_does_not_publish_ready(self):
        marker = self.root / "endpoint-tree.json"
        request = model_binding_payload(self.spec, self.root)
        responses = []
        def controlled_warm(_spec, _binding, operation):
            operation.run([sys.executable, "-c", TREE, str(marker)], env=self.host._child_env(), quiet=True)
        with mock.patch.object(runtime_app, "host", self.host), mock.patch.object(self.host, "warm_model", side_effect=controlled_warm):
            client = authenticated_client()
            thread = threading.Thread(target=lambda: responses.append(client.post("/listen/prepare", json=request)))
            thread.start()
            wait_until(marker.exists)
            response = client.post("/listen/cancel-preparation", json={key: request[key] for key in ("provider_id", "model_id", "preparation_revision")})
            thread.join(5)
            self.assertFalse(thread.is_alive())
            self.assertEqual(response.status_code, 200, response.text)
            self.assertEqual(response.json()["status"], "drained")
            self.assertEqual(responses[0].status_code, 409)
            self.assertTrue(all(not running(pid) for pid in json.loads(marker.read_text()).values()))
            self.assertFalse(self.host.preparations._active)
            self.assertNotEqual(client.post("/listen/prepare", json=request).status_code, 200)

    def test_control_signal_and_ack_do_not_queue_behind_busy_setup_executor(self):
        async def exercise():
            loop = asyncio.get_running_loop()
            loop.set_default_executor(ThreadPoolExecutor(max_workers=1))
            occupied, release = threading.Event(), threading.Event()
            def busy():
                occupied.set()
                release.wait(5)
            pending = loop.run_in_executor(None, busy)
            cancellation = None
            try:
                async def observed(event):
                    while not event.is_set():
                        await asyncio.sleep(0.001)
                await asyncio.wait_for(observed(occupied), 1)
                with self.host.preparations.begin(self.host._worker_key(self.spec), 1) as operation:
                    body = runtime_app.PreparationCancelRequest(provider_id=self.spec.provider_id, model_id=self.spec.model_id, preparation_revision=1)
                    cancellation = asyncio.create_task(runtime_app.listen_cancel_preparation(body))
                    await asyncio.wait_for(observed(operation.cancelled), 1)
                    self.assertFalse(cancellation.done(), "Control acknowledged before the setup owner drained")
                    self.assertFalse(release.is_set(), "Executor unexpectedly became available")
                response = await asyncio.wait_for(cancellation, 1)
                self.assertEqual(json.loads(response.body), {"status": "drained", "preparation_revision": 1})
            finally:
                release.set()
                await pending
                if cancellation is not None and not cancellation.done():
                    cancellation.cancel()
                    await asyncio.gather(cancellation, return_exceptions=True)
        with mock.patch.object(runtime_app, "host", self.host):
            asyncio.run(exercise())

    def test_cancelled_model_load_reaps_worker_and_returns_to_installed(self):
        marker = self.root / "load-started"
        script = "import sys,time; from pathlib import Path; sys.stdin.readline(); Path(sys.argv[1]).touch(); time.sleep(60)"
        process = subprocess.Popen([sys.executable, "-c", script, str(marker)], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        binding = ModelBinding(self.spec.provider_id, self.spec.model_id, self.root, self.root, "observed:test")
        key = self.host._worker_key(self.spec)
        self.host._workers[key] = WorkerProcess(process, threading.Lock(), key, binding=binding)
        errors = []
        def warm():
            try:
                with self.host.preparations.begin(key, 1) as operation:
                    self.host.warm_model(self.spec, binding, operation)
            except BaseException as error:
                errors.append(error)
        thread = threading.Thread(target=warm)
        thread.start()
        try:
            wait_until(marker.exists)
            self.host.preparations.cancel(key, 1)
            thread.join(3)
            self.assertFalse(thread.is_alive())
            self.assertIsInstance(errors[0], PreparationCancelled)
            self.assertIsNotNone(process.poll())
            self.assertTrue(process.stdin.closed and process.stdout.closed)
            self.assertEqual(self.host.model_status(self.spec, binding)[0], "installed")
        finally:
            if process.poll() is None:
                process.kill()
                process.wait(timeout=5)

    def test_warm_inference_does_not_enter_setup_registry_or_spawn_watchdog(self):
        binding = ModelBinding(self.spec.provider_id, self.spec.model_id, self.root, self.root, "observed:test")
        process = mock.Mock()
        process.poll.return_value = None
        process.stdin = process.stdout = None
        worker = WorkerProcess(process, threading.Lock(), self.host._worker_key(self.spec), binding=binding)
        self.host._workers[worker.engine] = worker
        with mock.patch.object(self.host.preparations, "begin", side_effect=AssertionError("warm path entered setup")), mock.patch.object(self.host.environments, "prepare", side_effect=AssertionError("warm path entered environment storage")), mock.patch("vox_jot_speech.preparation.subprocess.Popen", side_effect=AssertionError("warm path spawned setup")):
            self.assertIs(self.host.ensure_worker(self.spec, binding), worker)


if __name__ == "__main__":
    unittest.main()
