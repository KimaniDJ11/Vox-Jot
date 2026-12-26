"""File diagnostics use the same negotiated MLX worker and timed-result policy."""

from pathlib import Path
from vox_jot_owned_pcm_client import PcmClient, run


class Client(PcmClient):
    def __init__(self, python, adapter, core, expected_core):
        super().__init__(python, adapter, core, expected_core, "vox_jot_mlx.app")


if __name__ == "__main__":
    run(Client, Path(__file__).parent)
