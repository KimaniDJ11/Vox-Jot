"""Vox Jot's owned CPU emotion analysis adapter."""

import json
from pathlib import Path

PROTOCOL = json.loads((Path(__file__).parent / "protocol.json").read_text())
MODEL_ID = PROTOCOL["model_id"]
LABELS = frozenset(PROTOCOL["labels"])
