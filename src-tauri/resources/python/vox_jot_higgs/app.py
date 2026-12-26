"""Higgs's versioned contract uses the shared authenticated warm STT owner."""

import json
from pathlib import Path
from vox_jot_owned_pcm import create_pcm_app, run
from .models import dispose_model, load_model

PROTOCOL = json.loads((Path(__file__).parent / "protocol.json").read_text())


def create_app(session, loader=load_model, dispose=dispose_model, idle=30):
    return create_pcm_app(session, PROTOCOL, ("transformers",), loader, dispose, idle)


if __name__ == "__main__":
    run(create_app)
