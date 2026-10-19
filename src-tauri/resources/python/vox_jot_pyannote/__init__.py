"""Canonical local speaker pipelines behind the owned PCM boundary."""
import json
from pathlib import Path

PROTOCOL = json.loads((Path(__file__).parent / "protocol.json").read_text())
MODELS = {model["id"]: model for model in PROTOCOL["models"]}
MODEL_IDS = tuple(MODELS)
