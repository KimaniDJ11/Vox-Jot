"""Preserve FunASR's utterance classification on a prepared local CPU model."""

import gc
import json
import math
from pathlib import Path

from vox_jot_torch_guards import import_guarded_torch
from . import MODEL_ID, LABELS


def clean_label(raw):
    text = str(raw).strip()
    if not text or text == "<unk>":
        return "unknown"
    if "/" in text:
        text = text.split("/")[-1].strip()
    return text or "unknown"


class EmotionClassifier:
    def __init__(self, model):
        self.model = model

    def classify(self, audio):
        results = self.model.generate(
            audio, granularity="utterance", extract_embedding=False
        )
        if not results or len(results) != 1:
            raise ValueError("Emotion analysis did not return one complete utterance.")
        record = results[0]
        labels, values = record.get("labels", []), record.get("scores", [])
        if not labels or len(labels) != len(values):
            raise ValueError("Emotion analysis returned incomplete scores.")
        scores = []
        for label, value in zip(labels, values):
            label, value = clean_label(label), float(value)
            if not math.isfinite(value) or not 0 <= value <= 1:
                raise ValueError("Emotion analysis returned invalid scores.")
            if label != "unknown":
                scores.append({"label": label, "score": value})
        if len(scores) != len(LABELS) or {item["label"] for item in scores} != LABELS:
            raise ValueError("Emotion analysis did not return every canonical class.")
        top = max(scores, key=lambda item: item["score"])
        return {
            "source_model_id": MODEL_ID,
            "top_label": top["label"],
            "top_score": top["score"],
            "scores": scores,
        }


def load_model(key):
    model_id, source = json.loads(key)
    directory = Path(source)
    if model_id != MODEL_ID or not directory.is_absolute() or not all(
        (directory / name).is_file()
        for name in ("model.pt", "config.yaml", "configuration.json", "tokens.txt")
    ):
        raise ValueError("Install the canonical emotion model through Model Hub.")
    import_guarded_torch()
    from funasr import AutoModel

    return EmotionClassifier(
        AutoModel(
            model=str(directory),
            disable_update=True,
            device="cpu",
            trust_remote_code=False,
            disable_pbar=True,
            disable_log=True,
        )
    )


def dispose_model():
    gc.collect()
