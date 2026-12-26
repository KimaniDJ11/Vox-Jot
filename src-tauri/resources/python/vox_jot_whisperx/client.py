"""Diagnostics use the product's owned local PCM execution contract."""
from pathlib import Path
from vox_jot_owned_pcm_client import PcmClient, run
from . import MODEL_IDS


class WhisperxClient(PcmClient):
    def __init__(self, python, adapter, core, expected_core):
        super().__init__(python, adapter, core, expected_core, "vox_jot_whisperx.app")


if __name__ == "__main__":
    run(WhisperxClient, Path(__file__).parent, backends=MODEL_IDS)
