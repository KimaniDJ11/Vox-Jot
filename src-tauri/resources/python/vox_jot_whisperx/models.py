"""Local native WhisperX ASR and VAD; speaker selection stays with its owner."""
import gc
import json
import math
from pathlib import Path

from vox_jot_torch_guards import import_guarded_torch, harden_lightning_checkpoint_loading
from vox_jot_transcription_text import normalize_text
from . import MODELS
from vox_jot_pyannote.models import prepare_config


def validate_source(model_id, source):
    root = Path(source)
    if model_id not in MODELS or not root.is_absolute():
        raise ValueError("Install the canonical WhisperX model through Model Hub.")
    if not all((root / name).is_file() and (root / name).stat().st_size
               for name in MODELS[model_id]["required_files"]):
        raise ValueError("The canonical WhisperX checkpoint or tokenizer is incomplete.")
    config = json.loads((root / "config.json").read_text())
    if not isinstance(config, dict) or not config.get("lang_ids") or not config.get("alignment_heads"):
        raise ValueError("The canonical WhisperX model configuration is invalid.")
    speaker = MODELS[model_id]["speaker"]
    prepare_config(speaker["model_id"], str(root / speaker["folder"]))
    return root


def device_name():
    # CTranslate2 does not execute this provider on Metal. Report the actual
    # resource before model acquisition, rather than Torch's preferred device.
    import ctranslate2
    return "cuda" if ctranslate2.get_cuda_device_count() else "cpu"


def local_vad(torch, device):
    from pyannote.audio import Model
    from pyannote.audio.pipelines import VoiceActivityDetection
    checkpoint = Path(__file__).parent / "assets/pytorch_model.bin"
    if not checkpoint.is_file():
        raise ValueError("Prepare WhisperX's bundled VAD through Model Hub.")
    model = Model.from_pretrained(str(checkpoint), token=False)
    if model is None:
        raise RuntimeError("The bundled WhisperX VAD did not load.")

    class Segmentation(VoiceActivityDetection):
        # WhisperX 3.4.2's raw score algorithm, constructed with the native
        # Pyannote 4 API. No upstream source write or per-request token repair.
        def apply(self, file, hook=None):
            self.setup_hook(file, hook=hook)
            if self.training:
                if self.CACHED_SEGMENTATION not in file:
                    file[self.CACHED_SEGMENTATION] = self._segmentation(file)
                return file[self.CACHED_SEGMENTATION]
            return self._segmentation(file)

    vad = Segmentation(segmentation=model, token=False)
    vad.to(torch.device(device))
    vad.instantiate({"onset": 0.500, "offset": 0.363,
                     "min_duration_on": 0.1, "min_duration_off": 0.1})
    return vad


class WhisperAsr:
    def __init__(self, pipeline):
        self.pipeline = pipeline

    def transcribe(self, audio, text_policy, collect_segments=False):
        result = self.pipeline.transcribe(audio, batch_size=8)
        rows = result.get("segments")
        if not isinstance(rows, list):
            raise ValueError("WhisperX did not return a complete segment list.")
        text = normalize_text(" ".join(normalize_text(row.get("text")) for row in rows))
        segments = []
        if collect_segments:
            duration = round(len(audio) * 1000 / 16000)
            for row in rows:
                start, end = float(row["start"]), float(row["end"])
                if not math.isfinite(start) or not math.isfinite(end):
                    raise ValueError("WhisperX returned non-finite segment timing.")
                start_ms, end_ms = max(0, round(start * 1000)), max(0, round(end * 1000))
                start_ms, end_ms = min(duration, start_ms), min(duration, end_ms)
                segment_text = normalize_text(row.get("text"))
                if segment_text and end_ms > start_ms:
                    segments.append({"start_ms": start_ms, "end_ms": end_ms, "text": segment_text})
        return {"text": text, "segments": segments}


def load_model(key, *, device=None):
    model_id, source = json.loads(key)
    root = validate_source(model_id, source)
    torch = import_guarded_torch()
    harden_lightning_checkpoint_loading()
    from .asr import load_model as native_load
    device = device if device is not None else device_name()
    if device not in ("cpu", "cuda"):
        raise ValueError("WhisperX cannot execute on the requested device.")
    pipeline = native_load(str(root), device,
                           compute_type="float16" if device == "cuda" else "int8",
                           local_files_only=True, vad_model=local_vad(torch, device))
    return WhisperAsr(pipeline)


def dispose_model():
    gc.collect()
    torch = import_guarded_torch()
    if torch.cuda.is_available():
        torch.cuda.empty_cache()
