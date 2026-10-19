"""Local native pipeline preparation and unchanged waveform/turn algorithms."""

import gc
import json
import math
from pathlib import Path
import sys

from vox_jot_torch_guards import import_guarded_torch, harden_lightning_checkpoint_loading
from . import MODELS


def device_name(torch):
    if torch.cuda.is_available():
        return "cuda"
    if sys.platform == "darwin" and torch.backends.mps.is_available():
        return "mps"
    return "cpu"


def prepare_config(model_id, source):
    # Native readiness and the worker share this descriptor. Configuration is
    # materialized in memory once at model acquisition, never written/patched.
    root = Path(source)
    if model_id not in MODELS or not root.is_absolute():
        raise ValueError("Install a canonical speaker model through Model Hub.")
    descriptor = MODELS[model_id]
    if not all((root / name).is_file() for name in descriptor["required_files"]):
        raise ValueError("Install every canonical speaker pipeline component through Model Hub.")
    import yaml
    config = yaml.safe_load((root / "config.yaml").read_text())
    if not isinstance(config, dict) or not isinstance(config.get("pipeline"), dict):
        raise ValueError("The canonical speaker pipeline configuration is invalid.")
    node = config["pipeline"]
    if node.get("name") != "pyannote.audio.pipelines.SpeakerDiarization":
        raise ValueError("The speaker pipeline class is not canonical.")
    params = node.get("params")
    if not isinstance(params, dict):
        raise ValueError("The canonical speaker parameters are missing.")
    for component in descriptor["components"]:
        name = component["parameter"]
        if params.get(name) != component["upstream_reference"]:
            raise ValueError(f"The canonical {name} component reference is invalid.")
        params[name] = {"checkpoint": str(root), "token": False}
        if component["folder"] != ".":
            params[name]["subfolder"] = component["folder"]
    # No remaining dynamic class/preprocessor/device import or remote source.
    allowed = {"clustering", "segmentation", "segmentation_batch_size", "embedding",
               "embedding_batch_size", "embedding_exclude_overlap", "plda", "segmentation_step"}
    if set(params) - allowed or set(config) - {"version", "dependencies", "pipeline", "params"}:
        raise ValueError("The pipeline contains unsupported configuration authorities.")
    return config


class SpeakerPipeline:
    def __init__(self, pipeline, model_id, torch):
        self.pipeline, self.model_id, self.torch = pipeline, model_id, torch

    def diarize(self, audio):
        waveform = self.torch.tensor(audio, dtype=self.torch.float32).unsqueeze(0)
        with self.torch.inference_mode():
            output = self.pipeline({"waveform": waveform, "sample_rate": 16000})
        tracks = getattr(output, "speaker_diarization", output)
        turns = []
        duration_ms = round(len(audio) * 1000 / 16000)
        for segment, _, speaker in tracks.itertracks(yield_label=True):
            start, end = float(segment.start), float(segment.end)
            if not math.isfinite(start) or not math.isfinite(end):
                raise ValueError("The speaker pipeline returned non-finite timing.")
            start_ms = min(duration_ms, max(0, round(start * 1000)))
            end_ms = min(duration_ms, max(0, round(end * 1000)))
            if end_ms <= start_ms:
                continue
            turns.append({"speaker_id": str(speaker), "start_ms": start_ms,
                          "end_ms": end_ms, "confidence": None, "source_model_id": self.model_id})
        return turns


def load_model(key, *, device=None):
    model_id, source = json.loads(key)
    config = prepare_config(model_id, source)
    torch = import_guarded_torch()
    harden_lightning_checkpoint_loading()
    from pyannote.audio import Pipeline
    pipeline = Pipeline.from_pretrained(config, token=False)
    if pipeline is None:
        raise RuntimeError("The local canonical speaker pipeline did not load.")
    pipeline.to(torch.device(device if device is not None else device_name(torch)))
    return SpeakerPipeline(pipeline, model_id, torch)


def dispose_model():
    gc.collect()
    torch = import_guarded_torch()
    if torch.cuda.is_available():
        torch.cuda.empty_cache()
    if sys.platform == "darwin" and torch.backends.mps.is_available():
        torch.mps.empty_cache()
