"""Codecs are local model resources, never an import-time Hub download."""

import json
from dataclasses import dataclass
from pathlib import Path


@dataclass(frozen=True)
class CodecResource:
    # Codec weights belong to this resource, outside the language model's
    # parameter tree, quantization and strict checkpoint validation.
    model: object


def local_model(path):
    source = Path(path).expanduser()
    if (
        not source.is_dir()
        or not (source / "config.json").is_file()
        or not (source / "model.safetensors").is_file()
    ):
        raise FileNotFoundError("Install the model's codec dependency through Vox Jot.")
    return source


def load_snac(path):
    import mlx.core as mx
    from mlx_audio.codec.models.snac import SNAC

    source = local_model(path)
    model = SNAC.from_config(source / "config.json")
    model.load_weights(list(mx.load(str(source / "model.safetensors")).items()))
    mx.eval(model.parameters())
    model.eval()
    return model


def load_dac(path):
    import mlx.core as mx
    from mlx_audio.codec.models.descript import DAC as UpstreamDAC

    source = local_model(path)
    model = UpstreamDAC(**json.loads((source / "config.json").read_text()))
    model.load_weights(list(mx.load(str(source / "model.safetensors")).items()))
    mx.eval(model.parameters())
    model.eval()
    return model
