import unittest

from vox_jot_speech.config import ENGINE_SPECS
from vox_jot_speech.control_mapping import map_controls_for_engine, normalize_controls


class RuntimeControlsTest(unittest.TestCase):
    def test_normalize_controls_reads_nested_tuning_payload(self):
        controls = normalize_controls(
            {
                "tuning": {
                    "tempo_rate": 1.4,
                    "expressiveness": 0.6,
                    "randomness": 0.25,
                    "guidance": 0.85,
                    "repetition_penalty": 1.9,
                    "style_instructions": " calm and bright ",
                }
            }
        )

        self.assertEqual(controls["tempo_rate"], 1.4)
        self.assertEqual(controls["guidance"], 0.85)
        self.assertEqual(controls["repetition_penalty"], 1.9)
        self.assertEqual(controls["style_instructions"], "calm and bright")

    def test_chatterbox_mapping_uses_guidance_and_randomness(self):
        mapped = map_controls_for_engine(
            "chatterbox",
            {
                "tempo_rate": 1.0,
                "expressiveness": 0.55,
                "exaggeration": 0.8,
                "randomness": 0.35,
                "guidance": 0.9,
                "repetition_penalty": 1.7,
            },
        )

        self.assertEqual(mapped["cfg_weight"], 0.9)
        self.assertEqual(mapped["temperature"], 0.35)
        self.assertEqual(mapped["exaggeration"], 0.8)
        self.assertEqual(mapped["repetition_penalty"], 1.7)

    def test_chatterbox_turbo_is_cataloged_as_clone_and_tag_capable(self):
        spec = next(spec for spec in ENGINE_SPECS if spec.model_id == "chatterbox-turbo")

        self.assertEqual(spec.provider_id, "chatterbox")
        self.assertEqual(spec.license_label, "MIT")
        self.assertTrue(spec.supports_voice_cloning)
        self.assertTrue(spec.supports_inline_tags)
        self.assertIn("chatterbox-turbo/chatterbox-turbo", spec.model_dirs)
        control_ids = {control["id"] for control in spec.style_controls}
        self.assertEqual(
            control_ids,
            {"randomness", "repetition_penalty", "top_p", "top_k"},
        )

    def test_chatterbox_multilingual_is_cataloged_with_verified_controls(self):
        spec = next(spec for spec in ENGINE_SPECS if spec.model_id == "chatterbox-multilingual")

        self.assertEqual(spec.provider_id, "chatterbox")
        self.assertEqual(spec.license_label, "MIT")
        self.assertTrue(spec.supports_voice_cloning)
        self.assertFalse(spec.supports_inline_tags)
        self.assertIn("chatterbox-multilingual/chatterbox", spec.model_dirs)
        self.assertIn("fr", spec.supported_languages)
        self.assertIn("zh", spec.supported_languages)
        control_ids = {control["id"] for control in spec.style_controls}
        self.assertEqual(
            control_ids,
            {"guidance", "randomness", "exaggeration", "repetition_penalty", "top_p", "min_p"},
        )

    def test_supertonic_is_cataloged_with_fixed_voices_and_steps(self):
        spec = next(spec for spec in ENGINE_SPECS if spec.model_id == "supertonic-3")

        self.assertEqual(spec.provider_id, "supertonic")
        self.assertEqual(spec.license_label, "OpenRAIL-M")
        self.assertEqual(spec.default_voice, "M1")
        self.assertFalse(spec.supports_voice_cloning)
        self.assertFalse(spec.supports_instruction_prompt)
        self.assertTrue(spec.supports_inline_tags)
        self.assertIn("ko", spec.supported_languages)
        self.assertIn("vi", spec.supported_languages)
        self.assertNotIn("zh", spec.supported_languages)
        control_ids = {control["id"] for control in spec.style_controls}
        self.assertEqual(control_ids, {"tempo_rate", "quality_steps"})

    def test_supertonic_mapping_uses_speed_and_quality_steps(self):
        mapped = map_controls_for_engine(
            "supertonic",
            {
                "tempo_rate": 1.25,
                "quality_steps": 7,
                "randomness": 0.1,
            },
        )

        self.assertEqual(mapped, {"speed": 1.25, "quality_steps": 7})

    def test_unsupported_fields_are_ignored_for_openvoice(self):
        mapped = map_controls_for_engine(
            "openvoice",
            {
                "tempo_rate": 1.3,
                "guidance": 0.9,
                "randomness": 0.2,
            },
        )

        self.assertEqual(mapped, {"speed": 1.3})

    def test_chatterbox_turbo_mapping_omits_ignored_controls(self):
        mapped = map_controls_for_engine(
            "chatterbox",
            {
                "randomness": 0.4,
                "guidance": 0.9,
                "exaggeration": 1.4,
                "repetition_penalty": 1.6,
                "top_p": 0.85,
                "top_k": 250,
                "min_p": 0.1,
            },
            "chatterbox-turbo",
        )

        self.assertEqual(
            mapped,
            {
                "temperature": 0.4,
                "repetition_penalty": 1.6,
                "top_p": 0.85,
                "top_k": 250,
            },
        )

    def test_chatterbox_multilingual_mapping_uses_verified_defaults(self):
        mapped = map_controls_for_engine(
            "chatterbox",
            {
                "randomness": 0.8,
                "guidance": 0.4,
                "exaggeration": 0.6,
                "min_p": 0.04,
            },
            "chatterbox-multilingual",
        )

        self.assertEqual(
            mapped,
            {
                "cfg_weight": 0.4,
                "temperature": 0.8,
                "repetition_penalty": 2.0,
                "top_p": 1.0,
                "min_p": 0.04,
                "exaggeration": 0.6,
            },
        )


if __name__ == "__main__":
    unittest.main()
