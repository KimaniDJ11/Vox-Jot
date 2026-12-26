from vox_jot_speech.preparation import Preparation
"""Owned VibeVoice behavior. Controlled model APIs do not prove real tensor inference."""
from collections import OrderedDict
from contextlib import nullcontext
from dataclasses import replace
import json
from pathlib import Path
import tempfile
import threading
import types
import unittest
from unittest import mock
import wave

from vox_jot_speech import vibevoice
from vox_jot_speech.config import ENGINE_BY_IDENTITY, RuntimeConfig
from vox_jot_speech.engine_worker import EngineWorker
from vox_jot_speech.worker_host import WorkerHost, WorkerProcess


def wav(path):
    with wave.open(str(path), "wb") as w:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(24000)
        w.writeframes(b"\x01\x00" * 24)


class VibeVoiceTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory(prefix="vox-jot-vibe-")
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name).resolve()
        self.spec = ENGINE_BY_IDENTITY[("vibevoice", "vibevoice-realtime-0-5b")]
        for name in self.spec.layout["required_files"]:
            p = self.root / name
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_bytes(b"structural fixture")

    def test_one_generated_manifest_contains_every_voice_tokenizer_and_native_control(self):
        profile = vibevoice.resource_profile()
        self.assertEqual(len(profile["voices"]), 25)
        self.assertEqual(len({v["id"] for v in profile["voices"]}), 25)
        self.assertEqual(len({v["label"] for v in profile["voices"]}), 25)
        self.assertTrue(all(v["locale"] in (None, "en") for v in profile["voices"]))
        self.assertEqual(self.spec.default_voice, profile["default_voice"])
        required = set(self.spec.layout["required_files"])
        self.assertTrue(all(v["relative"] in required for v in profile["voices"]))
        self.assertTrue(all("qwen-tokenizer/" + p in required for p in profile["tokenizer_files"]))
        self.assertEqual(self.spec.style_controls[0]["default"], 1.3)

    def test_canonical_voice_listing_is_complete_and_does_not_load_the_model(self):
        worker = EngineWorker(self.spec.provider_id, self.spec.model_id, self.root, self.root, None)
        with mock.patch.object(vibevoice, "VibeVoiceEngine") as model:
            voices = worker.list_voices()
        self.assertEqual(len(voices), 25)
        model.assert_not_called()
        self.assertIsNone(worker.engine)
        self.assertEqual(vibevoice.selected_voice(None), "en-Carter_man")
        for bad in ("Carter", "unknown", "../voice.pt"):
            with self.assertRaises(ValueError):
                vibevoice.selected_voice(bad)
        (self.root / vibevoice.resource_profile()["voices"][0]["relative"]).unlink()
        with self.assertRaises(ValueError):
            vibevoice.voice_entries(self.root)

    def test_device_and_dtype_policy_preserves_mps_cuda_and_cpu(self):
        for mps, cuda, expected in [(True, True, ("mps", "f32", "sdpa")), (False, True, ("cuda", "bf16", "flash_attention_2")), (False, False, ("cpu", "f32", "sdpa"))]:
            torch = types.SimpleNamespace(backends=types.SimpleNamespace(mps=types.SimpleNamespace(is_available=lambda:mps)), cuda=types.SimpleNamespace(is_available=lambda:cuda), float32="f32", bfloat16="bf16")
            self.assertEqual(vibevoice.execution_device(torch), expected)

    def test_restricted_output_adapter_decodes_only_the_known_tensor_container(self):
        value = vibevoice._tensor_output("hidden", "cache", None, None)
        self.assertIs(type(value), OrderedDict)
        self.assertEqual(value, {"last_hidden_state": "hidden", "past_key_values": "cache"})

    def test_engine_is_loaded_once_and_reused_across_worker_chunks(self):
        worker = EngineWorker(self.spec.provider_id, self.spec.model_id, self.root, self.root, None)
        engine = mock.Mock(device="cpu")
        engine.model.parameters.return_value = iter([types.SimpleNamespace(device=types.SimpleNamespace(type="cpu", index=None))])
        engine.synthesize.side_effect = lambda payload, path: wav(path)
        with mock.patch.object(vibevoice, "VibeVoiceEngine", return_value=engine) as load:
            worker.warm()
            files = [worker.synthesize({"text": "first"}), worker.synthesize({"text": "second"})]
        load.assert_called_once_with(self.root)
        for path in files:
            with wave.open(str(path), "rb") as audio:
                self.assertEqual(audio.getnframes(), 24)
            path.unlink()
        self.assertEqual(engine.synthesize.call_count, 2)

    def test_normal_synthesis_preserves_cached_prompt_guidance_and_sampling(self):
        engine = object.__new__(vibevoice.VibeVoiceEngine)
        engine.torch = types.SimpleNamespace(no_grad=nullcontext)
        engine.prompts = {"en-Carter_man": {"immutable": [1]}}
        engine.model = mock.Mock()
        engine.model.generate.return_value = types.SimpleNamespace(speech_outputs=["samples"])
        engine.processor = mock.Mock(tokenizer="tokenizer")
        engine.processor.process_input_with_cached_prompt.return_value = {"inputs": "tokens"}
        engine.processor.save_audio.side_effect = lambda samples, output_path: wav(output_path)
        for cfg, expected in [(None, 1.3), (-9, 0.0), (9, 5.0)]:
            payload = {"text": "Test", "controls": {} if cfg is None else {"cfg_weight": cfg}}
            engine.synthesize(payload, self.root / "output.wav")
            self.assertEqual(engine.model.generate.call_args.kwargs["cfg_scale"], expected)
            self.assertEqual(engine.model.generate.call_args.kwargs["generation_config"], {"do_sample": False})
            cloned = engine.model.generate.call_args.kwargs["all_prefilled_outputs"]
            cloned["immutable"].append(2)
            self.assertEqual(engine.prompts["en-Carter_man"], {"immutable": [1]})
        for cfg in (float("nan"), float("inf")):
            with self.assertRaises(ValueError):
                engine.synthesize({"text":"Test", "controls":{"cfg_weight":cfg}}, self.root / "bad.wav")
        engine.processor.save_audio.side_effect = lambda samples, output_path: Path(output_path).write_bytes(b"invalid")
        engine.synthesize({"text":"Test"}, self.root / "bad.wav")
        with self.assertRaises((RuntimeError, wave.Error, EOFError)):
            vibevoice.validate_audio((self.root / "bad.wav").read_bytes())
        wav(self.root / "valid.wav")
        data = (self.root / "valid.wav").read_bytes()
        vibevoice.validate_audio(data)
        with self.assertRaises(RuntimeError):
            vibevoice.validate_audio(data[:-2])

    def test_setup_recipe_is_managed_pinned_and_failed_probe_cannot_activate(self):
        from vox_jot_speech.binding import ModelBinding
        from vox_jot_speech.provider_environment import plan
        host = WorkerHost(RuntimeConfig(self.root, self.root / "state", None))
        binding = ModelBinding(self.spec.provider_id, self.spec.model_id, self.root, self.root, "observed:fixture")
        recipe = plan(self.spec, binding, self.root)
        operation = Preparation()
        calls = []
        with mock.patch.object(operation, "run", side_effect=lambda command, **kwargs: calls.append(command)):
            recipe.install(self.root / "env/bin/python", operation, {})
        self.assertEqual(len(calls), 3)
        self.assertIn("--no-deps", calls[1])
        self.assertIn("#sha256=" + vibevoice.resource_profile()["source"]["sha256"], calls[1][-1])
        self.assertIn("direct_url.json", calls[-1][2])
        def build(python):
            python.parent.mkdir(parents=True, exist_ok=True); python.touch()
            recipe.install(python, operation, {})
        with mock.patch.object(operation, "run", side_effect=RuntimeError("missing imports")):
            with self.assertRaisesRegex(RuntimeError, "missing imports"):
                host.environments.prepare(recipe, operation, build)
        self.assertFalse(list(host.environments.root.rglob("active.json")))

    def test_unknown_process_termination_cannot_acknowledge_model_retirement(self):
        host = WorkerHost(RuntimeConfig(self.root, self.root / "state", None))
        process = mock.Mock()
        process.poll.return_value = None
        process.wait.side_effect = TimeoutError("still running")
        with self.assertRaises(RuntimeError):
            host._terminate_process(process)
        process.terminate.assert_called_once()
        process.kill.assert_called_once()

    def test_invalid_voice_does_not_load_a_model_or_start_synthesis(self):
        worker = EngineWorker(self.spec.provider_id, self.spec.model_id, self.root, self.root, None)
        with mock.patch.object(vibevoice, "VibeVoiceEngine") as load:
            with self.assertRaises(ValueError):
                worker.synthesize({"text":"Test", "voice":"not-a-canonical-voice"})
        load.assert_not_called()

    def test_shutdown_attempts_all_workers_and_retains_any_unreaped_process(self):
        host = WorkerHost(RuntimeConfig(self.root, self.root / "state", None))
        first = WorkerProcess(mock.Mock(), threading.Lock(), "vibevoice:vibevoice-realtime-0-5b")
        second = WorkerProcess(mock.Mock(), threading.Lock(), "kokoro:kokoro-82m-v1.0")
        for worker in [first, second]:
            worker.process.stdin = worker.process.stdout = None
            host._workers[worker.engine] = worker
        def terminate(process):
            if process is first.process:
                raise RuntimeError("still running")
        with mock.patch.object(host, "_terminate_process", side_effect=terminate) as stop:
            with self.assertRaises(RuntimeError):
                host.stop()
        self.assertEqual(stop.call_count, 2)
        self.assertIs(host._workers[first.engine], first)
        self.assertNotIn(second.engine, host._workers)
        with self.assertRaises(RuntimeError):
            host.model_access(self.spec, self.root, 1, "retire")

    def test_vibe_failure_reaps_its_worker_before_a_queued_request_can_retry(self):
        from vox_jot_speech.binding import ModelBinding
        host = WorkerHost(RuntimeConfig(self.root, self.root / "state", None))
        binding = ModelBinding(self.spec.provider_id, self.spec.model_id, self.root, self.root, "fixture")
        process = mock.Mock()
        process.poll.return_value = None
        process.stdin = process.stdout = None
        key = host._worker_key(self.spec)
        worker = WorkerProcess(process, threading.Lock(), key, binding=binding)
        host._workers[key] = worker
        with mock.patch.object(host, "ensure_worker", return_value=worker), mock.patch.object(host, "_send", side_effect=RuntimeError("load failed")), mock.patch.object(host, "_terminate_process") as terminate:
            terminate.side_effect = lambda process: self.assertTrue(worker.lock.locked())
            with self.assertRaises(RuntimeError):
                host.warm_model(self.spec, binding)
        self.assertNotIn(key, host._workers)
        self.assertEqual(host._model_states[key][0], "failed")


if __name__ == "__main__":
    unittest.main()
