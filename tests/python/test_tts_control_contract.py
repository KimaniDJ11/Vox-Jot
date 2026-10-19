"""Exercise native-generated control evidence against actual adapter mappings.

These are source contract tests. They do not load a model or establish audio
quality, installed-app readiness, platform support or benchmark results.
"""
from importlib.util import module_from_spec, spec_from_file_location
from contextlib import contextmanager
import hashlib
import json
from pathlib import Path
import sys
from types import ModuleType, SimpleNamespace
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "speech-runtime"))
sys.path.insert(0, str(ROOT / "src-tauri/resources/python"))
from runtime.config import ENGINE_SPECS
from runtime.control_mapping import map_controls_for_engine, normalize_controls
from vox_jot_mlx_tts.options import GenerationOptions

CONTRACT = json.loads((ROOT / "test-data/contracts/tts-controls.json").read_text())
MODELS = {(m["provider_id"], m["id"]): m for m in CONTRACT["models"]}
SOURCES = json.loads((ROOT / "test-data/contracts/mlx-tts-sources.json").read_text())


@contextmanager
def owned_algorithms(extra_modules=None):
    generate = ModuleType("mlx_audio.tts.generate")
    def no_audio(*_args, **_kwargs):
        raise AssertionError("Argument checks must not load model/audio assets")
    generate.load_audio = no_audio
    modules = {"numpy": ModuleType("numpy"), "mlx_audio": ModuleType("mlx_audio"),
        "mlx_audio.tts": ModuleType("mlx_audio.tts"), "mlx_audio.tts.generate": generate}
    modules.update(extra_modules or {})
    with patch.dict(sys.modules, modules):
        spec = spec_from_file_location("native_contract_generation", ROOT / "src-tauri/resources/python/vox_jot_mlx_tts/generation.py")
        algorithms = module_from_spec(spec)
        spec.loader.exec_module(algorithms)
        yield algorithms


class NativeControlContractTests(unittest.TestCase):
    def test_all_declared_mlx_controls_have_a_real_pinned_or_owned_argument_route(self):
        requirement = (ROOT / "src-tauri/resources/python/vox_jot_mlx_tts/requirements.txt").read_text()
        self.assertIn("archive/" + SOURCES["revision"] + ".tar.gz", requirement)
        aliases = {"tempo_rate":"speed", "randomness":"temperature", "style_instructions":"instruct"}
        for model in CONTRACT["models"]:
            if not model["provider_id"].startswith("mlx_"):
                continue
            controls = model["delivery_support"]["advanced_controls"]
            if not controls:
                continue
            with self.subTest(provider=model["provider_id"], model=model["id"]):
                source = SOURCES["providers"][model["provider_id"]]
                if not source["source"].startswith("https:"):
                    self.assertEqual(hashlib.sha256((ROOT / source["source"]).read_bytes()).hexdigest(), source["sha256"], "Refresh evidence after changing an owned graph")
                if model["provider_id"] == "mlx_lfm_audio":
                    self.assertLessEqual({c["id"] for c in controls}, {"randomness","style_instructions"})
                elif model["provider_id"] == "mlx_voxcpm":
                    self.assertLessEqual({c["id"] for c in controls}, {"cfg_weight","style_instructions"})
                else:
                    for control in controls:
                        self.assertIn(aliases.get(control["id"],control["id"]), source["parameters"], "An advertised field would be silently discarded")

    def test_native_and_pinned_speech_catalogs_declare_the_same_supported_controls(self):
        for spec in ENGINE_SPECS:
            with self.subTest(provider=spec.provider_id, model=spec.model_id):
                native = MODELS[spec.provider_id, spec.model_id]["delivery_support"]["advanced_controls"]
                self.assertEqual({c["id"] for c in native}, {c["id"] for c in spec.style_controls})
                for runtime in spec.style_controls:
                    declared = next(c for c in native if c["id"] == runtime["id"])
                    for field in ("min", "max", "step"):
                        if runtime.get(field) is not None:
                            self.assertAlmostEqual(declared[field], runtime[field], places=5)
                    self.assertAlmostEqual(declared["default_value"]["value"], runtime["default"], places=5)

    def test_each_advertised_speech_control_reaches_its_actual_engine_argument(self):
        aliases = {"tempo_rate": "speed", "randomness": "temperature", "guidance": "cfg_weight"}
        for spec in ENGINE_SPECS:
            for control in MODELS[spec.provider_id, spec.model_id]["delivery_support"]["advanced_controls"]:
                with self.subTest(model=spec.model_id, control=control["id"]):
                    # Test a real non-default change, bounded by its declaration.
                    value = control["default_value"]["value"] + control["step"]
                    if value > control["max"]:
                        value = control["default_value"]["value"] - control["step"]
                    if control["step"] == 1:
                        value = int(value)
                    tuning = {control["id"]: value}
                    normalized = normalize_controls({"tuning": tuning})
                    mapped = map_controls_for_engine(spec.provider_id, normalized, spec.model_id)
                    argument = aliases.get(control["id"], control["id"])
                    self.assertIn(argument, mapped)
                    self.assertAlmostEqual(mapped[argument], value, places=5)

    def test_native_mlx_request_is_accepted_by_the_owned_options_contract(self):
        options = GenerationOptions.from_request("synthetic-model", CONTRACT["mlx_example"])
        self.assertAlmostEqual(options.exaggeration, 1.15, places=5)
        self.assertEqual(options.top_k, 30)
        self.assertEqual(options.instruct, "Calm")

    def test_native_mlx_controls_reach_only_explicitly_supported_generate_parameters(self):
        # No GPU/runtime import is needed to exercise argument filtering. Stub
        # only unused audio dependencies; execute the real adapter function.
        with owned_algorithms() as algorithms:
            options = GenerationOptions.from_request("synthetic-model", CONTRACT["mlx_example"])
            class ExactModel:
                def generate(self, text, exaggeration, top_k, temperature):
                    return {"text": text, "exaggeration": exaggeration, "top_k": top_k, "temperature": temperature}
            model = ExactModel()
            mapped = algorithms.build_generation_kwargs(model, options, None, None)
            self.assertEqual(set(mapped), {"exaggeration", "top_k", "temperature"})
            result = model.generate(options.text, **mapped)
            self.assertAlmostEqual(result["exaggeration"], 1.15, places=5)
            self.assertEqual(result["top_k"], 30)
            self.assertAlmostEqual(result["temperature"], 0.4, places=5)

    def test_voxcpm_routes_guidance_and_embedded_instructions_to_the_owned_renderer(self):
        options = GenerationOptions.from_request("synthetic", {"text":"spoken", "cfg_weight":3.2, "instruct":"Calm"})
        with owned_algorithms() as algorithms:
            with patch.object(algorithms, "generate_voxcpm2_official", return_value=("synthetic audio",24000)) as render:
                result = algorithms.generate_voxcpm2_audio(SimpleNamespace(_decode_sample_rate=24000), options)
                self.assertEqual(result,("synthetic audio",24000))
                self.assertEqual(render.call_args.kwargs["cfg_value"],3.2)
                self.assertIn("Calm",render.call_args.kwargs["target_text"])
                self.assertIn("spoken",render.call_args.kwargs["target_text"])

    def test_lfm_routes_temperature_and_instructions_before_audio_inference(self):
        class StopBeforeInference(Exception):
            pass
        texts, calls = [], []
        class Chat:
            def __init__(self, processor):
                pass
            def new_turn(self, role):
                pass
            def add_text(self, text):
                texts.append(text)
            def end_turn(self):
                pass
            def __iter__(self):
                return iter([])
        def generate(**kwargs):
            calls.append(kwargs)
            raise StopBeforeInference()
        mx, mlx = ModuleType("mlx.core"), ModuleType("mlx")
        mlx.core = mx
        lfm = ModuleType("mlx_audio.sts.models.lfm_audio")
        lfm.ChatState, lfm.LFMModality = Chat, SimpleNamespace(AUDIO_OUT=1)
        constants = ModuleType("mlx_audio.sts.models.lfm_audio.model")
        constants.AUDIO_EOS_TOKEN = 1
        modules = {"mlx":mlx,"mlx.core":mx,"mlx_audio.sts":ModuleType("mlx_audio.sts"),
            "mlx_audio.sts.models":ModuleType("mlx_audio.sts.models"),
            "mlx_audio.sts.models.lfm_audio":lfm,"mlx_audio.sts.models.lfm_audio.model":constants}
        with owned_algorithms(modules) as algorithms:
            options = GenerationOptions.from_request("synthetic", {"text":"spoken", "temperature":0.35, "instruct":"Calm"})
            with self.assertRaises(StopBeforeInference):
                algorithms.generate_lfm_audio((SimpleNamespace(generate_sequential=generate),object()),options)
        self.assertEqual(calls[0]["temperature"],0.35)
        self.assertIn("Perform TTS. Calm",texts)
        self.assertIn("spoken",texts)


if __name__ == "__main__":
    unittest.main()
