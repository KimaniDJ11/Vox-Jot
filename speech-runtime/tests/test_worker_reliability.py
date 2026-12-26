import os
import subprocess
import sys
import tempfile
import threading
import unittest
from pathlib import Path
from unittest import mock

from vox_jot_speech.config import RuntimeConfig
from vox_jot_speech.engine_worker import EngineWorker
from vox_jot_speech.worker_host import WorkerHost, WorkerProcess


class WorkerReliabilityTest(unittest.TestCase):
    def test_worker_environment_preserves_required_state_without_shell_python_authorities(self):
        with tempfile.TemporaryDirectory() as temporary, mock.patch.dict(os.environ, {
            "VIRTUAL_ENV": "/developer/venv", "UV_ACTIVE": "1", "PYTHONHOME": "/developer/python",
            "PYTHONPATH": "/developer/modules", "PYTHONUSERBASE": "/developer/user",
            "__PYVENV_LAUNCHER__": "/developer/launcher", "SPEECH_MODEL_STORE": "/app/models",
            "PIP_TARGET": "/developer/packages", "PIP_PREFIX": "/developer/prefix",
            "PIP_CONFIG_FILE": "/developer/pip.conf", "PIP_USER": "1",
        }):
            env = self.make_host(Path(temporary))._child_env()
        for key in ("VIRTUAL_ENV", "UV_ACTIVE", "PYTHONHOME", "PYTHONPATH", "PYTHONUSERBASE", "__PYVENV_LAUNCHER__"):
            self.assertNotIn(key, env)
        self.assertEqual(env["PYTHONNOUSERSITE"], "1")
        self.assertEqual(env["SPEECH_MODEL_STORE"], "/app/models")
        self.assertNotIn("PIP_TARGET", env)
        self.assertNotIn("PIP_PREFIX", env)
        self.assertNotIn("PIP_USER", env)
        self.assertEqual(env["PIP_CONFIG_FILE"], os.devnull)

    def test_stop_reaps_every_owned_worker_and_closes_pipes(self):
        with tempfile.TemporaryDirectory() as temporary_dir:
            host = self.make_host(Path(temporary_dir))
            processes = []
            for index in range(2):
                process = subprocess.Popen(
                    [sys.executable, "-c", "import time; time.sleep(30)"],
                    stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                )
                processes.append(process)
                worker = WorkerProcess(process, threading.Lock(), f"test:{index}")
                host._workers[worker.engine] = worker
            try:
                host.stop()
                self.assertFalse(host._workers)
                for process in processes:
                    self.assertIsNotNone(process.poll())
                    self.assertTrue(process.stdin.closed)
                    self.assertTrue(process.stdout.closed)
                host.stop()
            finally:
                for process in processes:
                    host._terminate_process(process)

    def make_host(self, root: Path) -> WorkerHost:
        return WorkerHost(
            RuntimeConfig(
                model_store=root / "models",
                state_dir=root / "state",
                profiles_dir=None,
            )
        )

    def test_worker_noise_cannot_reset_response_timeout(self):
        script = """
import json
import sys
import time

sys.stdin.readline()
for _ in range(8):
    print("worker noise", flush=True)
    time.sleep(0.03)
print(json.dumps({"ok": True}), flush=True)
"""
        with tempfile.TemporaryDirectory() as temporary_dir:
            host = self.make_host(Path(temporary_dir))
            process = subprocess.Popen(
                [sys.executable, "-c", script],
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                stderr=subprocess.DEVNULL,
                text=True,
                bufsize=1,
            )
            worker = WorkerProcess(
                process=process,
                lock=threading.Lock(),
                engine="test:noise",
            )
            host._workers[worker.engine] = worker

            try:
                with self.assertRaises(RuntimeError):
                    host._send(worker, {"action": "test"}, response_timeout_secs=0.1)
                self.assertIsNotNone(process.poll())
            finally:
                host._terminate_process(process)

    def test_failed_synthesis_removes_partial_output(self):
        with tempfile.TemporaryDirectory() as temporary_dir:
            root = Path(temporary_dir)
            worker = EngineWorker("kokoro", "test", root, root / "state", None)
            worker._ensure_engine = lambda: None

            def write_then_fail(_payload, output_path):
                output_path.write_bytes(b"partial")
                raise RuntimeError("synthesis failed")

            worker._synthesize_kokoro = write_then_fail

            with (
                mock.patch(
                    "vox_jot_speech.engine_worker.tempfile.gettempdir",
                    return_value=temporary_dir,
                ),
                self.assertRaisesRegex(RuntimeError, "synthesis failed"),
            ):
                worker.synthesize({"text": "hello"})
            self.assertEqual(list(root.glob("vox-jot-*.wav")), [])

    def test_failed_voice_conversion_removes_partial_output(self):
        with tempfile.TemporaryDirectory() as temporary_dir:
            root = Path(temporary_dir)
            worker = EngineWorker("openvoice", "test", root, root / "state", None)
            worker._ensure_engine = lambda: None

            def write_then_fail(_payload, output_path):
                output_path.write_bytes(b"partial")
                raise RuntimeError("conversion failed")

            worker._convert_openvoice = write_then_fail

            with (
                mock.patch(
                    "vox_jot_speech.engine_worker.tempfile.gettempdir",
                    return_value=temporary_dir,
                ),
                self.assertRaisesRegex(RuntimeError, "conversion failed"),
            ):
                worker.convert_voice({})
            self.assertEqual(list(root.glob("vox-jot-voice-converter-*.wav")), [])


if __name__ == "__main__":
    unittest.main()
