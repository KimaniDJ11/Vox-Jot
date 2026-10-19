"""Kugel tokenizer ownership uses the installed model without changing upstream classes."""

from mlx_audio.tts.models.kugelaudio import (
    Model as UpstreamModel,
    ModelConfig as ModelConfig,
)
from transformers import AutoTokenizer


class Model(UpstreamModel):
    @staticmethod
    def post_load_hook(model, model_path):
        model.model_path = str(model_path)
        model.tokenizer = AutoTokenizer.from_pretrained(
            str(model_path), trust_remote_code=False, local_files_only=True
        )
        return model
