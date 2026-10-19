"""Private PCM/model lifecycle, sharing MLX admission with native dictation."""

import json
from pathlib import Path

from vox_jot_mlx.lifecycle import dispose_model
from vox_jot_mlx_diarization.model import MODEL_IDS, load_model
from vox_jot_owned_pcm import create_pcm_app, run

PROTOCOL = json.loads((Path(__file__).parent / "protocol.json").read_text())


def create_app(session, loader=load_model, dispose=dispose_model, idle=30):
    return create_pcm_app(
        session, PROTOCOL, MODEL_IDS, loader, dispose, idle, operation="diarization"
    )


if __name__ == "__main__":
    run(create_app)
