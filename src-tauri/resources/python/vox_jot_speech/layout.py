"""Generated native layout requirements, evaluated during preparation/inventory."""
from pathlib import Path
from .config import EngineSpec


def _file(path: Path) -> bool:
    try:
        return path.is_file() and path.stat().st_size > 0
    except OSError:
        return False


def checkpoint_root(spec: EngineSpec, payload: Path, conversion: bool = False) -> Path | None:
    required = spec.layout["conversion_files"] if conversion and spec.layout["conversion_files"] else spec.layout["required_files"]
    for relative in spec.layout["checkpoint_dirs"]:
        root = payload / relative
        if not all(_file(root / file) for file in required):
            continue
        try:
            if not conversion and not all(any(not file.name.startswith(".") and _file(file) for file in (root / directory).iterdir()) for directory in spec.layout["required_dirs"]):
                continue
        except OSError:
            continue
        return root
    return None


def payload_root(spec: EngineSpec, container: Path) -> Path | None:
    for relative in spec.layout["payload_dirs"]:
        payload = container / relative
        if checkpoint_root(spec, payload) is not None:
            if spec.provider_id == "vibevoice":
                for name in spec.layout["required_files"]:
                    current = payload
                    for component in Path(name).parts:
                        current = current / component
                        if current.is_symlink():
                            return None
            return payload
    return None
