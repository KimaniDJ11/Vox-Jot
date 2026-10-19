"""The canonical native Transformers file-ASR adapter contract."""

import json
from pathlib import Path

PROTOCOL = json.loads(Path(__file__).with_name("protocol.json").read_text())
MODELS = {model["id"]: model for model in PROTOCOL["models"]}
MODEL_IDS = tuple(MODELS)
