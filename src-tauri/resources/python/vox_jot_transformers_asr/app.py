"""One authenticated worker owns Granite/Cohere model and PCM execution."""

import os

# This owned policy is identical for native and diagnostic worker launches.
os.environ["PYTORCH_ENABLE_MPS_FALLBACK"] = "1"

from vox_jot_owned_pcm import create_pcm_app, run
from . import MODEL_IDS, PROTOCOL
from .models import load_model, dispose_model, device_name
from vox_jot_torch_guards import import_guarded_torch


def create_app(session, loader=None, dispose=dispose_model, idle=30):
    # Probe once before the owned announcement, without loading any model.
    # Native admission uses this authenticated, cached resource descriptor.
    device = device_name(import_guarded_torch()) if loader is None else "cpu"
    loader = loader if loader is not None else lambda key: load_model(key, device=device)
    return create_pcm_app(
        session, {**PROTOCOL, "execution_device": device}, MODEL_IDS, loader, dispose, idle
    )


if __name__ == "__main__":
    run(create_app)
