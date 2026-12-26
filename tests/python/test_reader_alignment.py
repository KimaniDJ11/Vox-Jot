"""Reader alignment math and offline invocation; real model acceptance is separate."""
import contextlib
import importlib.util
import io
import json
import os
from pathlib import Path
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch
import wave

PATH = Path(__file__).resolve().parents[2] / "src-tauri/resources/python/reader_align.py"
spec = importlib.util.spec_from_file_location("reader_align", PATH)
reader = importlib.util.module_from_spec(spec)
spec.loader.exec_module(reader)


class ReaderAlignment(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.model = self.root / "model"
        self.model.mkdir()
        for name in ("config.json", "model.bin", "tokenizer.json", "vocabulary.txt"):
            (self.model / name).write_bytes(b"fixture, not real model weights")
        self.wav = self.root / "speech.wav"
        with wave.open(str(self.wav), "wb") as out:
            out.setnchannels(1)
            out.setsampwidth(2)
            out.setframerate(16000)
            out.writeframes(b"\0\0" * 16000)

    def test_local_model_forces_offline_loading_without_alias_or_env_selection(self):
        load = Mock(return_value=object())
        with patch.dict(sys.modules, {"faster_whisper": SimpleNamespace(WhisperModel=load)}), patch.dict(os.environ, {"VOX_JOT_READER_ALIGN_MODEL": "remote/alias"}):
            with patch.dict(os.environ, {}, clear=False):
                reader.load_model(str(self.model))
                self.assertEqual(os.environ["HF_HUB_OFFLINE"], "1")
                self.assertEqual(os.environ["TRANSFORMERS_OFFLINE"], "1")
        load.assert_called_once_with(str(self.model), device="cpu", compute_type="int8", local_files_only=True)

    def test_model_alias_relative_or_incomplete_model_fails_before_import(self):
        load = Mock()
        with patch.dict(sys.modules, {"faster_whisper": SimpleNamespace(WhisperModel=load)}):
            for name in ("base", "Systran/faster-whisper-base", "relative/model", str(self.root / "missing")):
                with self.assertRaises(ValueError):
                    reader.load_model(name)
            (self.model / "tokenizer.json").unlink()
            with self.assertRaises(ValueError):
                reader.load_model(str(self.model))
        load.assert_not_called()

    def test_cli_requires_prepared_model_even_with_legacy_manifest_alias(self):
        manifest = self.root / "manifest.json"
        manifest.write_text(json.dumps({"model": "base", "items": []}))
        with patch.object(sys, "argv", [str(PATH), "--manifest", str(manifest)]), contextlib.redirect_stderr(io.StringIO()):
            with self.assertRaises(SystemExit) as error:
                reader.main()
        self.assertEqual(error.exception.code, 2)

    def test_existing_character_timeline_produces_one_monotonic_record_per_token(self):
        model = SimpleNamespace(transcribe=lambda *_a, **_kw: ([SimpleNamespace(words=[SimpleNamespace(word="hello", start=.1, end=.4), SimpleNamespace(word="world", start=.5, end=.9)])], None))
        words = reader.align_item(model, str(self.wav), "Hello world.", "en")
        self.assertEqual([w["text"] for w in words], ["Hello", "world."])
        self.assertLessEqual(words[0]["end_ms"], words[1]["start_ms"])
        self.assertEqual(words[-1]["end_ms"], 1000)

    def test_provider_failure_does_not_write_fake_precise_timings(self):
        model = SimpleNamespace(transcribe=Mock(side_effect=RuntimeError("fixture failure")))
        self.assertEqual(reader.align_item(model, str(self.wav), "Hello world.", "en"), [])

    def test_main_reports_actual_written_count_and_atomic_valid_sidecar(self):
        target = self.root / "speech.words.json"
        manifest = self.root / "manifest.json"
        manifest.write_text(json.dumps({"language": "en", "items": [{"wav": str(self.wav), "text": "Hello world.", "out": str(target)}]}))
        result = [{"text": "Hello", "start_ms": 0, "end_ms": 500}, {"text": "world.", "start_ms": 500, "end_ms": 1000}]
        output = io.StringIO()
        with patch.object(sys, "argv", [str(PATH), "--manifest", str(manifest), "--model-dir", str(self.model)]), patch.object(reader, "load_model", return_value=object()), patch.object(reader, "align_item", return_value=result), contextlib.redirect_stdout(output):
            self.assertEqual(reader.main(), 0)
        self.assertEqual(json.loads(output.getvalue()), {"aligned": 1, "total": 1})
        self.assertEqual(json.loads(target.read_text()), result)
        self.assertFalse(Path(str(target) + ".tmp").exists())

    def test_empty_alignment_reports_zero_and_preserves_fallback(self):
        target = self.root / "speech.words.json"
        manifest = self.root / "manifest.json"
        manifest.write_text(json.dumps({"items": [{"wav": str(self.wav), "text": "Hello.", "out": str(target)}]}))
        output = io.StringIO()
        with patch.object(sys, "argv", [str(PATH), "--manifest", str(manifest), "--model-dir", str(self.model)]), patch.object(reader, "load_model", return_value=object()), patch.object(reader, "align_item", return_value=[]), contextlib.redirect_stdout(output):
            self.assertEqual(reader.main(), 0)
        self.assertEqual(json.loads(output.getvalue()), {"aligned": 0, "total": 1})
        self.assertFalse(target.exists())


if __name__ == "__main__":
    unittest.main()
