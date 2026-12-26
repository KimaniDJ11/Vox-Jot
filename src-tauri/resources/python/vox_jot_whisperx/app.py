"""One authenticated, bounded warm WhisperX execution worker."""
import os

os.environ["HF_HUB_OFFLINE"] = "1"
os.environ["TRANSFORMERS_OFFLINE"] = "1"
os.environ["HF_HUB_DISABLE_TELEMETRY"] = "1"
os.environ["PYANNOTE_METRICS_ENABLED"] = "0"
os.environ["TOKENIZERS_PARALLELISM"] = "false"

from vox_jot_owned_pcm import create_pcm_app, run
from . import MODEL_IDS, PROTOCOL
from .models import device_name, dispose_model, load_model


def create_app(session, loader=None, dispose=dispose_model, idle=30):
    device = device_name() if loader is None else "cpu"
    loader = loader if loader is not None else lambda key: load_model(key, device=device)
    return create_pcm_app(session, {**PROTOCOL, "execution_device": device},
                          MODEL_IDS, loader, dispose, idle)


if __name__ == "__main__":
    run(create_app)
