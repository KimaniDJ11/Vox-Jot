"""Loaded-component and readiness boundaries; fixture devices are not GPU proof."""
import copy
from pathlib import Path
import tempfile
import threading
import types
import unittest
from unittest import mock

from vox_jot_speech.config import ENGINE_BY_IDENTITY, RuntimeConfig, WORKER_RESOURCE_CONTRACT
from vox_jot_speech.binding import ModelBinding
from vox_jot_speech.engine_worker import EngineWorker
from vox_jot_speech.resources import ComponentResources, ResourceError, requirements, validate
from vox_jot_speech.worker_host import WorkerHost, WorkerProcess


def controlled_resources(provider, role="tts", *, backend="cpu", index=None):
    """An explicit controlled worker response, not an actual tensor load."""
    r = requirements(provider)
    return {"schema_version": 1, "revision": 1, "components": [
        {"component": name, "backend": backend, "device_index": index, "evidence": r["evidence"]}
        for name in r[role]
    ]}


class Anchor:
    def __init__(self, backend="cpu", index=None):
        self.calls = 0
        self.device = types.SimpleNamespace(type=backend, index=index)

    def parameters(self):
        self.calls += 1
        yield types.SimpleNamespace(device=self.device)
        raise AssertionError("Resource observation traversed the graph")

    def to(self, device):
        return self

    def eval(self):
        return self


class ResourcesTest(unittest.TestCase):
    def test_canonical_contract_covers_every_model_and_conversion_capability(self):
        self.assertEqual(WORKER_RESOURCE_CONTRACT["schema_version"], 1)
        for spec in ENGINE_BY_IDENTITY.values():
            r = requirements(spec.provider_id)
            self.assertTrue(r["tts"])
            self.assertEqual(bool(r["conversion"]), spec.supports_voice_conversion)
            self.assertTrue(validate(spec.provider_id, controlled_resources(spec.provider_id)).tts_ready)

    def test_actual_anchor_device_overrides_configured_availability_and_is_read_once(self):
        for backend, index, expected in [("cpu", None, None), ("cuda", 3, 3), ("mps", None, 0)]:
            with self.subTest(backend=backend):
                graph = ComponentResources("kokoro")
                model = Anchor(backend, index)
                graph.torch({"model": model})
                update = graph.response_update()
                self.assertEqual(update["resources"]["components"][0]["device_index"], expected)
                self.assertEqual(update["resources"]["components"][0]["backend"], backend)
                for _ in range(100):
                    self.assertEqual(graph.response_update(), {})
                self.assertEqual(model.calls, 1)

    def test_failed_observation_cannot_partially_publish_a_graph(self):
        graph = ComponentResources("chatterbox")
        for bad in [Anchor("meta"), Anchor("cuda"), Anchor("cpu", 0), object()]:
            with self.assertRaises(ResourceError):
                graph.torch({"t3": Anchor(), "s3gen": bad, "ve": Anchor()})
            self.assertEqual(graph.response_update(), {})
            self.assertIsNone(graph.observed)

    def test_lazy_components_extend_one_worker_without_rebinding_prior_resources(self):
        graph = ComponentResources("openvoice")
        graph.torch({"converter": Anchor("cuda", 0)})
        first = graph.response_update()["resources"]
        graph.torch({"melo_EN": Anchor("cpu")})
        second = graph.response_update()["resources"]
        self.assertEqual(second["revision"], first["revision"] + 1)
        self.assertEqual(first["components"][0], second["components"][0])
        prior = validate("openvoice", first)
        self.assertTrue(validate("openvoice", second, prior).tts_ready)
        for change in ("shrink", "move", "rollback", "same-revision"):
            bad = copy.deepcopy(second)
            if change == "shrink": bad["components"] = bad["components"][1:]
            if change == "move": bad["components"][0]["device_index"] = 1
            if change == "rollback": bad["revision"] = 0
            if change == "same-revision": bad["revision"] = first["revision"]
            with self.subTest(change=change), self.assertRaises(ResourceError):
                validate("openvoice", bad, prior)

    def test_unknown_duplicate_or_unobserved_evidence_is_rejected(self):
        good = controlled_resources("kokoro")
        for field, value in [("component", "unknown"), ("evidence", "configured-device"), ("backend", "meta"), ("device_index", True)]:
            bad = copy.deepcopy(good)
            bad["components"][0][field] = value
            with self.subTest(field=field), self.assertRaises(ResourceError):
                validate("kokoro", bad)
        bad = copy.deepcopy(good)
        bad["components"] *= 2
        with self.assertRaises(ResourceError): validate("kokoro", bad)
        bad["components"] = []
        with self.assertRaises(ResourceError): validate("kokoro", bad)

    def test_pinned_onnx_reports_real_session_providers_without_torch_detection(self):
        sessions = {name: mock.Mock() for name in requirements("supertonic")["tts"]}
        for session in sessions.values(): session.get_providers.return_value = ["CPUExecutionProvider"]
        engine = types.SimpleNamespace(model=types.SimpleNamespace(**sessions))
        worker = EngineWorker("supertonic", "supertonic", Path("/controlled"), Path("/controlled"), None)
        with mock.patch.dict("sys.modules", {"supertonic": types.SimpleNamespace(TTS=mock.Mock(return_value=engine))}), mock.patch("vox_jot_speech.engine_worker.detect_device", side_effect=AssertionError("ONNX imported Torch")):
            worker.warm()
            worker.warm()
        self.assertEqual(worker.device, "cpu")
        self.assertTrue(worker.resources.observed.tts_ready)
        for session in sessions.values(): session.get_providers.assert_called_once_with()
        sessions["dp_ort"].get_providers.return_value = ["CUDAExecutionProvider", "CPUExecutionProvider"]
        with self.assertRaises(ResourceError): ComponentResources("supertonic").onnx(sessions)

    def test_all_torch_engine_loaders_observe_their_actual_components(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            for provider, model_id in [("kokoro", "kokoro-82m-v1.0"), ("chatterbox", "chatterbox"), ("chatterbox", "chatterbox-multilingual"), ("chatterbox", "chatterbox-turbo"), ("xtts", "xtts-v2"), ("openvoice", "openvoice"), ("vibevoice", "vibevoice-realtime-0-5b")]:
                with self.subTest(provider=provider, model=model_id):
                    worker = EngineWorker(provider, model_id, root, root, None)
                    worker._checkpoint_root = lambda: root
                    worker._is_chatterbox_turbo_root = lambda path: False
                    modules = {}
                    if provider == "kokoro":
                        modules = {"kokoro.model": types.SimpleNamespace(KModel=mock.Mock(return_value=Anchor("mps")))}
                    elif provider == "chatterbox":
                        engine = types.SimpleNamespace(t3=Anchor("mps"), s3gen=Anchor(), ve=Anchor())
                        cls = types.SimpleNamespace(from_local=mock.Mock(return_value=engine))
                        modules = {"chatterbox.tts": types.SimpleNamespace(ChatterboxTTS=cls), "chatterbox.mtl_tts": types.SimpleNamespace(ChatterboxMultilingualTTS=cls), "chatterbox.tts_turbo": types.SimpleNamespace(ChatterboxTurboTTS=cls)}
                    elif provider == "xtts":
                        io = types.SimpleNamespace(load_fsspec=mock.Mock())
                        engine = types.SimpleNamespace(tts_model=Anchor(), vocoder_model=Anchor())
                        constructor = mock.Mock(return_value=engine)
                        modules = {"TTS": types.ModuleType("TTS"), "TTS.tts": types.ModuleType("TTS.tts"), "TTS.tts.models": types.SimpleNamespace(xtts=types.SimpleNamespace()), "TTS.utils": types.SimpleNamespace(io=io), "TTS.utils.io": io, "TTS.utils.synthesizer": types.SimpleNamespace(Synthesizer=constructor)}
                    elif provider == "openvoice":
                        converter = types.SimpleNamespace(model=Anchor("mps"), watermark_model=Anchor(), load_ckpt=mock.Mock())
                        melo = mock.Mock(side_effect=lambda **kwargs: types.SimpleNamespace(model=Anchor()))
                        modules = {"torch": types.ModuleType("torch"), "melo.api": types.SimpleNamespace(TTS=melo), "openvoice.api": types.SimpleNamespace(ToneColorConverter=mock.Mock(return_value=converter))}
                    else:
                        modules = {}
                    from vox_jot_speech import vibevoice
                    with mock.patch.dict("sys.modules", modules), mock.patch("vox_jot_speech.engine_worker.detect_device", return_value="mps"), mock.patch.object(vibevoice, "VibeVoiceEngine", return_value=types.SimpleNamespace(model=Anchor("mps"), device="mps")):
                        worker.warm()
                        first = worker.resources.response_update()["resources"]
                        worker.warm()
                        self.assertEqual(worker.resources.response_update(), {})
                        self.assertTrue(validate(provider, first).tts_ready)
                        if provider == "xtts":
                            constructor.assert_called_once_with(model_dir=str(root), use_cuda=False)
                            self.assertEqual(worker.device, "cpu")
                        if provider == "openvoice":
                            for language in ("EN", "ES", "FR", "ZH", "JP", "KR"):
                                worker._openvoice_melo(language)
                                worker._openvoice_melo(language)
                            self.assertEqual(melo.call_count, 6)
                            self.assertEqual(len(worker.resources.response_update()["resources"]["components"]), 8)

    def test_conversion_only_graph_does_not_establish_speech_readiness(self):
        converter = types.SimpleNamespace(s3gen=Anchor("cuda", 1), ve=Anchor("cuda", 1))
        worker = EngineWorker("chatterbox", "chatterbox", Path("/controlled"), Path("/controlled"), None)
        worker._chatterbox_voice_converter_root = lambda: Path("/controlled")
        with mock.patch.dict("sys.modules", {"chatterbox.vc": types.SimpleNamespace(ChatterboxVC=types.SimpleNamespace(from_local=mock.Mock(return_value=converter)))}), mock.patch("vox_jot_speech.engine_worker.detect_device", return_value="cuda"):
            worker._ensure_chatterbox_voice_converter()
            worker._ensure_chatterbox_voice_converter()
        self.assertTrue(worker.resources.observed.conversion_ready)
        self.assertFalse(worker.resources.observed.tts_ready)
        self.assertEqual(converter.s3gen.calls, 1)

    def test_host_rejects_bare_success_and_retires_under_the_same_graph_lock(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            spec = ENGINE_BY_IDENTITY[("kokoro", "kokoro-82m-v1.0")]
            binding = ModelBinding(spec.provider_id, spec.model_id, root, root, "observed:fixture")
            host = WorkerHost(RuntimeConfig(root, root, None))
            process = mock.Mock()
            process.poll.return_value = None
            process.stdin = process.stdout = None
            worker = WorkerProcess(process, threading.Lock(), host._worker_key(spec), binding=binding)
            host._workers[worker.engine] = worker
            with mock.patch.object(host, "_send", return_value={"ok": True}), mock.patch.object(host, "_terminate_process", side_effect=lambda _:self.assertTrue(worker.lock.locked())) as terminate:
                with self.assertRaisesRegex(ResourceError, "required speech"):
                    host.warm_model(spec, binding)
                terminate.assert_called_once_with(process)
            self.assertNotIn(worker.engine, host._workers)
            self.assertNotEqual(host.model_status(spec, binding)[0], "ready")

    def test_cached_host_chunks_never_reprobe_or_revalidate_resource_reports(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            spec = ENGINE_BY_IDENTITY[("kokoro", "kokoro-82m-v1.0")]
            binding = ModelBinding(spec.provider_id, spec.model_id, root, root, "observed:fixture")
            host = WorkerHost(RuntimeConfig(root, root, None))
            process = mock.Mock()
            process.poll.return_value = None
            process.stdin = process.stdout = None
            worker = WorkerProcess(process, threading.Lock(), host._worker_key(spec), binding=binding)
            host._workers[worker.engine] = worker
            with mock.patch.object(host, "_send", return_value={"ok": True, "resources": controlled_resources("kokoro")}):
                ack = host.warm_model(spec, binding)
            self.assertEqual(ack["worker_id"], worker.worker_id)
            self.assertEqual(ack["model_binding"]["model_generation"], binding.model_generation)
            with mock.patch.object(host, "_send", return_value={"ok": True}) as send, mock.patch("vox_jot_speech.worker_host.validate_resources", side_effect=AssertionError("warm chunk revalidated resources")), mock.patch.object(ModelBinding, "validate", side_effect=AssertionError("warm chunk accessed disk")):
                for _ in range(10): host._execute_model(spec, binding, "synthesize", {})
                self.assertEqual(host.warm_model(spec, binding), ack)
                self.assertEqual(send.call_count, 10)
