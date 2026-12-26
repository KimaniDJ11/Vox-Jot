"""Diagnostics use the same private PCM and canonical score contract as native."""

from vox_jot_owned_pcm_client import PcmClient


class EmotionClient(PcmClient):
    def __init__(self, python, adapter, core, expected_core):
        super().__init__(python, adapter, core, expected_core, "vox_jot_emotion.app")

    def classify(self, pcm, timeout=300):
        return self.execute_pcm("v1/audio/emotion/pcm", pcm, timeout, "emotion", {})
