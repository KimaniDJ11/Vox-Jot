"""Diagnostics call the product's canonical owned PCM contract."""

from pathlib import Path
from vox_jot_owned_pcm_client import PcmClient, run
from . import MODEL_IDS


class TransformersAsrClient(PcmClient):
    def __init__(self, python, adapter, core, expected_core):
        super().__init__(python, adapter, core, expected_core, "vox_jot_transformers_asr.app")


if __name__ == "__main__":
    run(TransformersAsrClient, Path(__file__).parent, backends=MODEL_IDS)
