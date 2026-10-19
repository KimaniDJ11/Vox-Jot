"""One local, immutable model-loader contract with explicit owned graph variants."""

import importlib
from dataclasses import dataclass


@dataclass(frozen=True)
class PreparedModel:
    model: object
    kind: str | None
    config: dict


from pathlib import Path


def load_tts(source, dependencies_root=None):
    from mlx_audio import utils
    from mlx_audio.tts.utils import MODEL_REMAPPING
    import mlx.core as mx

    path = Path(source).expanduser()
    dependencies = (
        Path(dependencies_root).expanduser() if dependencies_root else path.parent
    )
    if not path.is_dir():
        raise FileNotFoundError(
            "Install this model through Vox Jot before preparation."
        )
    config = utils.load_config(path)
    config["model_path"] = str(path)
    name_parts = utils.get_model_name_parts(path)
    model_type = (
        config.get("model_type")
        or config.get("architecture")
        or (name_parts[0].lower() if name_parts else None)
    )
    if model_type == "llama" and "acoustic_dim" in config:
        model_type = "tada"
    if model_type == "lfm_audio":
        from mlx_audio.sts.models.lfm_audio import LFM2AudioModel, LFM2AudioProcessor

        return PreparedModel(
            (
                LFM2AudioModel.from_pretrained(str(path)),
                LFM2AudioProcessor.from_pretrained(str(path)),
            ),
            model_type,
            config,
        )
    if model_type == "voxcpm2":
        from vox_jot_mlx_tts.generation import load_voxcpm2_model

        return PreparedModel(load_voxcpm2_model(str(path)), model_type, config)
    modules = {
        "kugelaudio": "kugel",
        "llama": "llama",
        "qwen3": "qwen3",
        "zonos2": "zonos2",
    }
    if model_type in modules:
        architecture = importlib.import_module(
            "vox_jot_mlx_tts.models." + modules[model_type]
        )
    else:
        architecture, _ = utils.get_model_class(
            model_type, utils.get_model_name_parts(path), "tts", MODEL_REMAPPING
        )
    if model_type in {"indextts", "llama"}:
        config.setdefault("tokenizer_name", str(path))
    if model_type in {"llama", "qwen3"}:
        config["codec_path"] = str(dependencies / "snac_24khz")
    if model_type == "zonos2":
        config["dac_model_id"] = str(dependencies / "descript-audio-codec-44khz")
    args_type = getattr(
        architecture, "ModelConfig", getattr(architecture, "ModelArgs", None)
    )
    args = args_type.from_dict(config) if args_type is not None else config
    model = architecture.Model(args)
    weights = utils.load_weights(path)
    if hasattr(model, "sanitize"):
        weights = model.sanitize(weights)
    utils.apply_quantization(
        model, config, weights, getattr(model, "model_quant_predicate", None)
    )
    model.load_weights(list(weights.items()), strict=True)
    mx.eval(model.parameters())
    model.eval()
    hook = getattr(architecture.Model, "post_load_hook", None)
    model = hook(model, path) if hook else model
    kind = getattr(model, "model_type", None)
    if callable(kind):
        kind = kind()
    return PreparedModel(model, kind if isinstance(kind, str) else model_type, config)
