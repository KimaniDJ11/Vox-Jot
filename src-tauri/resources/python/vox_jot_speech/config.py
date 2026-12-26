from __future__ import annotations

import json
import os
import platform
from dataclasses import dataclass
from pathlib import Path, PurePosixPath

ADAPTER_PROTOCOL = json.loads(Path(__file__).with_name("protocol.json").read_text())


@dataclass(frozen=True)
class EngineSpec:
    provider_id: str
    model_id: str
    label: str
    description: str
    engine_family: str
    license_label: str | None
    model_dirs: tuple[str, ...]
    layout: dict[str, tuple[str, ...]]
    supported_languages: tuple[str, ...]
    supports_voice_cloning: bool
    supports_instruction_prompt: bool
    supports_inline_tags: bool
    supports_voice_conversion: bool
    default_voice: str | None
    style_controls: tuple[dict, ...]


def load_manifest(path: Path) -> dict:
    if path.stat().st_size > 1024 * 1024:
        raise ValueError("The bundled Speech model manifest exceeds its size limit.")
    manifest = json.loads(path.read_text())
    if manifest.get("schema_version") != 1 or manifest.get("protocol") != ADAPTER_PROTOCOL:
        raise ValueError("The bundled Speech model manifest does not match this adapter.")
    return manifest


def load_engine_specs(path: Path, *, manifest: dict | None = None) -> tuple[EngineSpec, ...]:
    manifest = load_manifest(path) if manifest is None else manifest
    specs, identities = [], set()
    for model in manifest["models"]:
        identity = (model["provider_id"], model["model_id"])
        if not all(isinstance(value, str) and value and "/" not in value and "\\" not in value and ":" not in value for value in identity) or identity in identities:
            raise ValueError("The Speech manifest contains an invalid or duplicate model identity.")
        identities.add(identity)
        layout = model["layout"]
        for key in ("payload_dirs", "checkpoint_dirs", "required_files", "required_dirs", "conversion_files"):
            if not isinstance(layout.get(key), list):
                raise ValueError("The Speech model layout is incomplete.")
        if not layout["payload_dirs"] or not layout["checkpoint_dirs"] or not layout["required_files"]:
            raise ValueError("The Speech model layout has no inference requirements.")
        for values in [model["model_dirs"], *layout.values()]:
            for value in values:
                if not isinstance(value, str) or PurePosixPath(value).is_absolute() or ".." in PurePosixPath(value).parts or "\\" in value or ":" in value:
                    raise ValueError("The Speech model manifest contains an unsafe relative path.")
        specs.append(EngineSpec(
            **{key: model[key] for key in (
                "provider_id", "model_id", "label", "description", "engine_family", "license_label",
                "supports_voice_cloning", "supports_instruction_prompt", "supports_inline_tags", "supports_voice_conversion", "default_voice")},
            model_dirs=tuple(model["model_dirs"]),
            layout={key: tuple(value) for key, value in layout.items()},
            supported_languages=tuple(model["supported_languages"]),
            style_controls=tuple(model["style_controls"]),
        ))
    if not specs:
        raise ValueError("The Speech model manifest is empty.")
    return tuple(specs)


_MANIFEST_PATH = Path(__file__).with_name("models.generated.json")
MANIFEST = load_manifest(_MANIFEST_PATH)
ENGINE_SPECS = load_engine_specs(_MANIFEST_PATH, manifest=MANIFEST)
WORKER_RESOURCE_CONTRACT = MANIFEST["worker_resource_contract"]
ENGINE_BY_IDENTITY = {(spec.provider_id, spec.model_id): spec for spec in ENGINE_SPECS}


def current_platform() -> str:
    system = platform.system().lower()
    return "darwin" if system == "darwin" else system


@dataclass(frozen=True)
class RuntimeConfig:
    model_store: Path
    state_dir: Path
    profiles_dir: Path | None


def load_runtime_config() -> RuntimeConfig:
    # Production startup always supplies app-managed paths. A developer home
    # folder must never silently substitute a missing app configuration.
    model_store = os.environ.get("SPEECH_MODEL_STORE")
    state = os.environ.get("SPEECH_RUNTIME_STATE_DIR")
    if not model_store or not state:
        raise ValueError("The owned Speech adapter requires model and state directories.")
    profiles = os.environ.get("SPEECH_VOICE_PROFILES_DIR")
    return RuntimeConfig(Path(model_store), Path(state), Path(profiles) if profiles else None)
