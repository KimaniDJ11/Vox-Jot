"""Gemma's versioned contract delegates execution and leases to the shared STT owner."""

import json
from pathlib import Path
from vox_jot_owned_pcm import create_pcm_app, model_key as key_for, run
from .models import dispose_model, load_model

PROTOCOL = json.loads((Path(__file__).parent / "protocol.json").read_text())
BACKENDS = ("mlx-vlm", "transformers")


def model_key(source, backend):
    return key_for(source, backend, BACKENDS)


def create_app(session, loader=load_model, dispose=dispose_model, idle=30):
    return create_pcm_app(session, PROTOCOL, BACKENDS, loader, dispose, idle)


if __name__ == "__main__":
    run(create_app)
