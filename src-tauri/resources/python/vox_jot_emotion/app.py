"""CPU emotion work shares the private PCM lifecycle, independent of GPU ASR."""

from vox_jot_owned_pcm import create_pcm_app, run
from . import MODEL_ID, PROTOCOL
from .model import load_model, dispose_model


def create_app(session, loader=load_model, dispose=dispose_model, idle=30):
    return create_pcm_app(
        session, PROTOCOL, (MODEL_ID,), loader, dispose, idle, operation="emotion"
    )


if __name__ == "__main__":
    run(create_app)
