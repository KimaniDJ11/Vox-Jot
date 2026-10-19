import sys
from types import ModuleType, SimpleNamespace
import unittest
from unittest.mock import patch

from vox_jot_mlx.transcription import MlxModel, timed_segments
from vox_jot_mlx.vibevoice import VibeVoiceTranscript


class TranscriptionTests(unittest.TestCase):
    def run_model(self, model, *, segments=False, policy="provider_text", structured=False):
        audio = [0.1, -0.2]
        with patch.dict(
            sys.modules, {"mlx": ModuleType("mlx"), "mlx.core": SimpleNamespace(array=lambda data: data)}
        ):
            return MlxModel(model, structured_transcript=structured).transcribe(audio, policy, segments)

    def test_waveform_and_declared_vibevoice_rate_are_preserved(self):
        calls = []
        model = SimpleNamespace(
            generate=lambda audio, sampling_rate=None: (
                calls.append((audio, sampling_rate)) or {"text": " hello "}
            )
        )
        result = self.run_model(model)
        self.assertEqual(calls, [([0.1, -0.2], 16000)])
        self.assertEqual(result, {"text": "hello", "segments": []})

    def test_file_json_uses_actual_parsed_segments_without_losing_timing(self):
        result = SimpleNamespace(
            text='[{"Content": "Hello\\nthere"}]',
            segments=[{"start_time": 1.234, "end_time": 2.567, "text": "Hello\nthere"}],
        )
        model = SimpleNamespace(generate=lambda _: result)
        self.assertEqual(
            self.run_model(model, segments=True, structured=True),
            {
                "text": "Hello there",
                "segments": [{"start_ms": 1234, "end_ms": 2567, "text": "Hello there"}],
            },
        )

    def test_native_parakeet_sentences_and_zero_start_are_preserved(self):
        result = SimpleNamespace(
            segments=[],
            sentences=[
                SimpleNamespace(start=0, end=1.25, text="First."),
                SimpleNamespace(start=1.25, end=2, text="Second."),
            ],
        )
        self.assertEqual(
            timed_segments(result),
            [
                {"start_ms": 0, "end_ms": 1250, "text": "First."},
                {"start_ms": 1250, "end_ms": 2000, "text": "Second."},
            ],
        )

    def test_confidence_only_entries_do_not_invent_timestamps(self):
        self.assertEqual(
            timed_segments({"segments": [{"text": "hello", "confidence": 0.9}]}), []
        )

    def test_dictation_does_not_touch_or_serialize_provider_segments(self):
        class Result:
            text = "raw\nprovider"

            @property
            def segments(self):
                raise AssertionError("dictation walked file timestamps")

        self.assertEqual(
            self.run_model(
                SimpleNamespace(generate=lambda _: Result()), policy="dictation"
            ),
            {"text": "raw\nprovider", "segments": []},
        )

    def test_structured_text_is_plain_for_dictation_without_timestamp_conversion(self):
        class Segment:
            text = "spoken words"

            @property
            def start(self):
                raise AssertionError("dictation converted timestamps")

        model = SimpleNamespace(
            generate=lambda _: SimpleNamespace(
                text='[{"Content":"spoken words"}]', segments=[Segment()]
            )
        )
        self.assertEqual(
            self.run_model(model, policy="dictation", structured=True),
            {"text": "spoken words", "segments": []},
        )
        from vox_jot_owned_pcm import TranscriptBlocked

        with self.assertRaises(TranscriptBlocked):
            VibeVoiceTranscript().parse_transcription('[{"Content":')

    def test_ordinary_brackets_and_braces_are_transcript_text(self):
        for text in ("[inaudible] hello", "{braces}", "[]", "{}"):
            for policy in ("provider_text", "dictation"):
                with self.subTest(text=text, policy=policy):
                    self.assertEqual(
                        self.run_model(SimpleNamespace(generate=lambda _: {"text": text}), policy=policy),
                        {"text": text, "segments": []},
                    )

    def test_structured_transcript_requires_a_complete_frame_even_with_parsed_prefix(self):
        from vox_jot_owned_pcm import TranscriptBlocked

        for text in ('[{"Content":"prefix"},', '[{"Content":"prefix"}] trailing',
                     '[{"Content":"prefix"}] [{"Content":', '{}', '[{}]',
                     '[{"Content": 42}]', '```json\n[{"Content":"prefix"}]'):
            with self.subTest(text=text), self.assertRaises(TranscriptBlocked):
                VibeVoiceTranscript().parse_transcription(text)
        for text, expected in (("[]", ""), ('```json\n[{"Content":"spoken words"}]\n```', "spoken words")):
            segments = VibeVoiceTranscript().parse_transcription(text)
            self.assertEqual(
                self.run_model(SimpleNamespace(generate=lambda _: {"text": text, "segments": segments}), structured=True)["text"], expected
            )

    def test_owned_structured_parser_preserves_all_pinned_timestamp_and_speaker_keys(self):
        parser = VibeVoiceTranscript()
        for text in ('[{"Start time":0,"End time":1.5,"Speaker ID":2,"Content":"hello"}]',
                     '{"Start":0,"End":1.5,"Speaker":2,"Content":"hello"}',
                     '```\n[{"Start":0,"End":1.5,"Speaker":2,"Content":"hello"}]\n```'):
            self.assertEqual(parser.parse_transcription(text), [{"start": 0, "end": 1.5, "speaker_id": 2, "text": "hello"}])

    def test_file_normalization_and_generator_completion_are_preserved(self):
        self.assertEqual(
            self.run_model(
                SimpleNamespace(
                    generate=lambda _: {"text": "<|channel|>final hello\nthere"}
                )
            )["text"],
            "hello there",
        )

        def generate(_):
            yield "hello "
            yield SimpleNamespace(text="there")

        self.assertEqual(
            self.run_model(SimpleNamespace(generate=generate))["text"], "hello there"
        )

    def test_invalid_text_or_timestamps_never_return_a_partial_success(self):
        with self.assertRaises(RuntimeError):
            self.run_model(SimpleNamespace(generate=lambda _: {"text": None}))
        for timestamp in (float("nan"), float("inf")):
            with self.assertRaises(RuntimeError):
                timed_segments(
                    {"segments": [{"start": 0, "end": timestamp, "text": "hello"}]}
                )


if __name__ == "__main__":
    unittest.main()
