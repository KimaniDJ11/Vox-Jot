"""The prepared architecture, not transcript punctuation, owns text format."""

from pathlib import Path
import sys
import tempfile
from types import ModuleType, SimpleNamespace
import unittest
from unittest.mock import patch

from vox_jot_mlx.models import load_stt
from vox_jot_mlx.vibevoice import VibeVoiceTranscript


class ModelPreparationTests(unittest.TestCase):
    def test_resolved_architecture_declares_structured_output_once_at_load(self):
        class Model:
            def __init__(self, _config):
                pass

            def load_weights(self, _weights, strict):
                assert strict is False

            def parameters(self):
                return []

            def eval(self):
                pass

        architecture = SimpleNamespace(Model=Model)
        for resolved in ("vibevoice_asr", "parakeet", "voxtral"):
            with self.subTest(resolved=resolved), tempfile.TemporaryDirectory() as temporary:
                utils = SimpleNamespace(
                    load_config=lambda _: {"model_type": "alias"},
                    get_model_name_parts=lambda _: ["vibevoice-name-is-not-a-contract"],
                    get_model_class=lambda *_: (architecture, resolved),
                    load_weights=lambda _: {},
                    apply_quantization=lambda *_: None,
                )
                mlx_audio = ModuleType("mlx_audio")
                mlx_audio.utils = utils
                with patch.dict(sys.modules, {
                    "mlx": ModuleType("mlx"), "mlx.core": SimpleNamespace(eval=lambda _: None),
                    "mlx_audio": mlx_audio, "mlx_audio.stt": ModuleType("mlx_audio.stt"),
                    "mlx_audio.stt.utils": SimpleNamespace(MODEL_REMAPPING={}),
                    "vox_jot_mlx.voxtral": architecture,
                }):
                    prepared = load_stt(str(Path(temporary)))
                self.assertEqual(prepared.structured_transcript, resolved == "vibevoice_asr")
                self.assertEqual(isinstance(prepared.model, VibeVoiceTranscript), resolved == "vibevoice_asr")
                self.assertIsInstance(prepared.model, Model)


if __name__ == "__main__":
    unittest.main()
