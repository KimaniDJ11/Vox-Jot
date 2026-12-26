"""One private, authenticated speaker worker with actual resource admission."""
import os

os.environ["PYTORCH_ENABLE_MPS_FALLBACK"] = "1"
os.environ["PYANNOTE_METRICS_ENABLED"] = "0"
os.environ["HF_HUB_DISABLE_TELEMETRY"] = "1"
os.environ["HF_HUB_OFFLINE"] = "1"

from vox_jot_owned_pcm import create_pcm_app, run
from vox_jot_torch_guards import import_guarded_torch
from . import MODEL_IDS, PROTOCOL
from .models import load_model, dispose_model, device_name


def create_app(session, loader=None, dispose=dispose_model, idle=30):
    device = device_name(import_guarded_torch()) if loader is None else "cpu"
    loader = loader if loader is not None else lambda key: load_model(key, device=device)
    return create_pcm_app(session, {**PROTOCOL, "execution_device": device},
                          MODEL_IDS, loader, dispose, idle, operation="diarization")


if __name__ == "__main__":
    run(create_app)
