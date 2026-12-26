"""A native-owned installation identity; receipt checks run only on cold binding."""
from dataclasses import dataclass
import json
from pathlib import Path
from .config import EngineSpec

# Generated from the native transaction contract, not a Python receipt writer.
RECEIPT_FILE = json.loads(Path(__file__).with_name("models.generated.json").read_text())["installation_receipt"]

@dataclass(frozen=True)
class ModelBinding:
    provider_id: str
    model_id: str
    model_path: Path
    model_root: Path
    model_generation: str

    def validate(self, spec: EngineSpec) -> None:
        if (self.provider_id, self.model_id) != (spec.provider_id, spec.model_id):
            raise ValueError("The model binding belongs to another provider/model.")
        if not self.model_generation or not self.model_root.is_absolute() or not self.model_path.is_absolute():
            raise ValueError("An absolute, generation-qualified model binding is required.")
        root = self.model_root.resolve(strict=True)
        payload = self.model_path.resolve(strict=True)
        if root != self.model_root or payload != self.model_path or not payload.is_relative_to(root):
            raise ValueError("The model binding does not address its canonical installation.")
        receipt = root / RECEIPT_FILE
        if receipt.exists():
            if receipt.is_symlink() or receipt.stat().st_size > 1024 * 1024:
                raise ValueError("The installation receipt is invalid.")
            value = json.loads(receipt.read_text())
            if value.get("schema") != 1 or value.get("artifact_id") != f"{spec.provider_id}:{spec.model_id}" or value.get("generation") != self.model_generation:
                raise ValueError("The model installation generation changed. Select the model again.")
        elif not self.model_generation.startswith("observed:"):
            raise ValueError("The model installation receipt is missing. Select the model again.")
        from .layout import payload_root
        if payload_root(spec, payload) != payload:
            raise ValueError("The model is missing required inference files. Reinstall from Model Hub.")
