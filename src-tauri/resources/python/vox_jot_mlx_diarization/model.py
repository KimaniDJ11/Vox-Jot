"""Retain Sortformer's offline/streaming algorithms on a leased warm model."""

from __future__ import annotations

import json
import math
from pathlib import Path

MODEL_IDS = ("mlx-sortformer-4spk-v1", "mlx-sortformer-4spk-v2-1")


def speaker_turn(segment, model_id):
    def field(name, fallback=None):
        return (
            segment.get(name, fallback)
            if isinstance(segment, dict)
            else getattr(segment, name, fallback)
        )

    speaker = field("speaker", field("speaker_id", "SPEAKER_00"))
    start = float(field("start", field("start_time", 0)))
    end = float(field("end", field("end_time", start)))
    confidence = field("confidence")
    if confidence is not None:
        confidence = float(confidence)
    if not all(math.isfinite(value) for value in (start, end)) or (
        confidence is not None and not math.isfinite(confidence)
    ):
        raise ValueError("Sortformer returned non-finite speaker timing or confidence.")
    start_ms, end_ms = max(0, round(start * 1000)), max(0, round(end * 1000))
    if end_ms <= start_ms:
        return None
    return {
        "speaker_id": str(speaker),
        "start_ms": start_ms,
        "end_ms": end_ms,
        "confidence": confidence,
        "source_model_id": model_id,
    }


class Sortformer:
    def __init__(self, model, model_id):
        if model_id not in MODEL_IDS:
            raise ValueError("Unknown canonical Sortformer model.")
        self.model, self.model_id = model, model_id

    def diarize(self, audio):
        if hasattr(self.model, "generate_stream") and self.model_id.endswith("v2-1"):
            raw = []
            for result in self.model.generate_stream(
                audio, sample_rate=16000, chunk_duration=5.0, verbose=False
            ):
                raw.extend(getattr(result, "segments", []) or [])
        else:
            result = self.model.generate(
                audio, sample_rate=16000, threshold=0.5, verbose=False
            )
            raw = getattr(result, "segments", []) or []
        return [
            turn
            for segment in raw
            if (turn := speaker_turn(segment, self.model_id)) is not None
        ]


def load_model(key):
    model_id, source = json.loads(key)
    if model_id not in MODEL_IDS:
        raise ValueError("Unknown canonical Sortformer model.")
    directory = Path(source)
    if not directory.is_absolute() or not all(
        (directory / name).is_file() for name in ("config.json", "model.safetensors")
    ):
        raise ValueError("Install the complete Sortformer model through Model Hub.")
    from mlx_audio.vad import load

    return Sortformer(load(str(directory)), model_id)
