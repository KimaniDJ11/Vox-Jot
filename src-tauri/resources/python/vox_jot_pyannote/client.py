"""Diagnostics consume the same native speaker/model/provenance protocol."""
from vox_jot_owned_pcm_client import PcmClient


class DiarizationClient(PcmClient):
    def __init__(self, python, adapter, core, expected_core):
        super().__init__(python, adapter, core, expected_core, "vox_jot_pyannote.app")

    def diarize(self, pcm, timeout=300):
        return self.execute_pcm("v1/audio/diarization/pcm", pcm, timeout, "speaker_turns", {})
