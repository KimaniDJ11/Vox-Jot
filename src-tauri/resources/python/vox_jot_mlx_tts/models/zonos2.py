"""Zonos owns a prepared local DAC as part of the model's lease."""

from mlx_audio.tts.models.zonos2 import (
    Model as UpstreamModel,
    ModelConfig as ModelConfig,
)
from vox_jot_mlx_tts.models.local_codecs import load_dac


class Model(UpstreamModel):
    def _load_dac(self):
        if self._dac is None:
            self._dac = load_dac(self.config.dac_model_id)
        return self._dac

    @classmethod
    def post_load_hook(cls, model, model_path):
        model = UpstreamModel.post_load_hook(model, model_path)
        model._load_dac()
        return model
