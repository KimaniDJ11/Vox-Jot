"""Local model loading is an adapter operation, never installed source surgery."""

from pathlib import Path
from vox_jot_mlx.transcription import MlxModel


def load_stt(source: str):
    from mlx_audio import utils
    from mlx_audio.stt.utils import MODEL_REMAPPING
    import mlx.core as mx

    path = Path(source).expanduser()
    if not path.is_dir():
        raise FileNotFoundError("Install this model through Vox Jot before preparation.")
    config = utils.load_config(path)
    config["model_path"] = str(path)
    name_parts = utils.get_model_name_parts(path)
    # Existing converted NeMo models omit model_type. Preserve upstream's
    # installed-folder resolution until the canonical manifest supplies it.
    model_type = config.get("model_type") or config.get("architecture") or (name_parts[0] if name_parts else None)

    # Parakeet is a declared architecture, not a replacement of upstream globals.
    remapping = {**MODEL_REMAPPING, "parakeet": "parakeet"}
    architecture, resolved_type = utils.get_model_class(
        model_type, name_parts, "stt", remapping
    )
    if resolved_type == "voxtral":
        from vox_jot_mlx import voxtral as architecture

    model_class = architecture.Model
    if resolved_type == "vibevoice_asr":
        from vox_jot_mlx.vibevoice import VibeVoiceTranscript

        class OwnedVibeVoice(VibeVoiceTranscript, model_class):
            pass

        model_class = OwnedVibeVoice

    model_config = (
        architecture.ModelConfig.from_dict(config)
        if hasattr(architecture, "ModelConfig") else config
    )
    model = model_class(model_config)
    weights = utils.load_weights(path)
    if hasattr(model, "sanitize"):
        weights = model.sanitize(weights)
    utils.apply_quantization(model, config, weights, getattr(model, "model_quant_predicate", None))
    model.load_weights(list(weights.items()), strict=False)
    mx.eval(model.parameters())
    model.eval()
    if hasattr(model_class, "post_load_hook"):
        model = model_class.post_load_hook(model, path)
    return MlxModel(model, structured_transcript=resolved_type == "vibevoice_asr")
