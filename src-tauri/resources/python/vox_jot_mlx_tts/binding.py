"""Immutable local MLX artifact identity; filesystem checks are cold only."""

from dataclasses import dataclass
import json
from pathlib import Path
from uuid import UUID

RECEIPT = ".vox-jot-install.json"


@dataclass(frozen=True)
class ModelBinding:
    artifact_id: str
    model_root: str
    model_path: str
    model_generation: str

    @classmethod
    def parse(cls, source, value):
        if not isinstance(value, dict) or set(value) != set(cls.__annotations__):
            raise ValueError("An owned model generation binding is required.")
        if any(not isinstance(v, str) or not v or len(v.encode()) > 4096 for v in value.values()):
            raise ValueError("The model generation binding is invalid.")
        binding = cls(**value)
        if len(binding.artifact_id) > 256 or ":" not in binding.artifact_id:
            raise ValueError("A canonical model artifact identity is required.")
        if source != binding.model_path or not Path(source).is_absolute() or not Path(binding.model_root).is_absolute():
            raise ValueError("The model must use its owned local path.")
        return binding

    def validate(self):
        try:
            self._validate()
        except OSError as exc:
            raise ValueError("The local model files are unavailable. Refresh Model Hub and retry.") from exc

    def _validate(self):
        root, payload = Path(self.model_root), Path(self.model_path)
        if root.resolve(strict=True) != root or payload.resolve(strict=True) != payload or not payload.is_relative_to(root):
            raise ValueError("The model binding is outside its resolved installation.")
        receipt = root / RECEIPT
        if receipt.is_symlink():
            raise ValueError("The model installation receipt must not be a link.")
        if receipt.exists():
            if not receipt.is_file() or receipt.stat().st_size > 1024 * 1024:
                raise ValueError("The model installation receipt is invalid.")
            value = json.loads(receipt.read_text())
            if not isinstance(value, dict) or value.get("schema") != 1 or value.get("artifact_id") != self.artifact_id or value.get("generation") != self.model_generation:
                raise ValueError("The model installation generation changed. Refresh Model Hub.")
        else:
            if not self.model_generation.startswith("observed:"):
                raise ValueError("This model installation generation has no receipt.")
            UUID(self.model_generation.removeprefix("observed:"))
        config = payload / "config.json"
        if not config.is_file() or config.stat().st_size > 8 * 1024 * 1024 or not isinstance(json.loads(config.read_text()), dict):
            raise ValueError("The local model configuration is invalid.")
        if not any(p.is_file() and p.stat().st_size > 0 for p in payload.iterdir() if p.suffix in {".safetensors", ".npz"}):
            raise ValueError("The local model weights are missing.")


def contains(root, path):
    return Path(path).is_relative_to(Path(root))


def diagnostic_binding(artifact_id, model_path, store):
    """Cold diagnostic discovery only; production bindings come from native leases."""
    logical, store = Path(model_path).absolute(), Path(store).absolute()
    payload = logical.resolve(strict=True)
    if not logical.is_relative_to(store):
        raise ValueError("The diagnostic model is outside its selected store.")
    root = payload
    for candidate in (logical, *logical.parents):
        if not candidate.is_relative_to(store) or candidate == store:
            break
        receipt = candidate / RECEIPT
        if receipt.exists() or receipt.is_symlink():
            root = candidate.resolve(strict=True)
            break
    receipt = root / RECEIPT
    # An observed UUID stays stable in one diagnostic client until its directory
    # identity changes. No receipt or model file is rewritten by a diagnostic.
    if receipt.exists() and not receipt.is_symlink():
        if not receipt.is_file() or receipt.stat().st_size > 1024 * 1024:
            raise ValueError("The diagnostic model receipt is invalid.")
        generation = json.loads(receipt.read_text()).get("generation")
    else:
        from uuid import uuid5, NAMESPACE_URL
        stat = root.stat()
        generation = "observed:" + str(uuid5(NAMESPACE_URL, f"{root}:{stat.st_dev}:{stat.st_ino}:{stat.st_birthtime_ns if hasattr(stat, 'st_birthtime_ns') else stat.st_ctime_ns}"))
    value = dict(artifact_id=artifact_id, model_root=str(root), model_path=str(payload), model_generation=generation)
    binding = ModelBinding.parse(str(payload), value)
    binding.validate()
    return vars(binding)
