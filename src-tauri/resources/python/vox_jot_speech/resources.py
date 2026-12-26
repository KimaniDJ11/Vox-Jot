"""Observed component anchors, cached only when a graph component is created.

This is not a tensor census or a memory budget. CUDA indices are process-local;
they must not be mistaken for physical GPU identities across runtimes.
"""
from dataclasses import dataclass
from .config import WORKER_RESOURCE_CONTRACT


class ResourceError(RuntimeError):
    pass


def requirements(provider: str) -> dict:
    return WORKER_RESOURCE_CONTRACT["providers"][provider]


@dataclass(frozen=True)
class ObservedResources:
    snapshot: dict
    tts_ready: bool
    conversion_ready: bool


def validate(provider: str, value, prior: ObservedResources | None = None) -> ObservedResources:
    """Called only for a changed graph report, under the exact worker lock."""
    def invalid():
        return ResourceError("The Speech worker did not report valid loaded component resources.")
    contract = WORKER_RESOURCE_CONTRACT
    if not isinstance(value, dict) or set(value) != {"schema_version", "revision", "components"}:
        raise invalid()
    if type(value["schema_version"]) is not int or value["schema_version"] != contract["schema_version"] or type(value["revision"]) is not int or not 0 < value["revision"] < 2**64:
        raise invalid()
    components = value["components"]
    if not isinstance(components, list) or not 0 < len(components) <= contract["max_components"]:
        raise invalid()
    r = requirements(provider)
    allowed = set(r["tts"] + r["conversion"] + r["optional"])
    observed = {}
    for c in components:
        if not isinstance(c, dict) or set(c) != {"component", "backend", "device_index", "evidence"}:
            raise invalid()
        name, backend, index = c["component"], c["backend"], c["device_index"]
        if not isinstance(name, str) or name not in allowed or name in observed or c["evidence"] != r["evidence"]:
            raise invalid()
        if not ((backend == "cpu" and index is None) or (backend == "mps" and type(index) is int and index == 0) or (backend == "cuda" and type(index) is int and 0 <= index <= 2**32-1)):
            raise invalid()
        if r["evidence"] == "onnx-providers" and backend != "cpu":
            raise invalid()
        observed[name] = dict(c)
    # A worker may add a lazily loaded Melo/conversion component. It cannot
    # silently shrink or move an already observed graph to a different device.
    if prior is not None:
        old = prior.snapshot
        if value["revision"] < old["revision"] or (value["revision"] == old["revision"] and value != old):
            raise invalid()
        if any(observed.get(c["component"]) != c for c in old["components"]):
            raise invalid()
    snapshot = {"schema_version": value["schema_version"], "revision": value["revision"], "components": list(observed.values())}
    return ObservedResources(snapshot, bool(r["tts"]) and set(r["tts"]) <= observed.keys(), bool(r["conversion"]) and set(r["conversion"]) <= observed.keys())


class ComponentResources:
    def __init__(self, provider: str):
        self.provider = provider
        self.observed: ObservedResources | None = None
        self._reported_revision = 0

    def _commit(self, components: list[dict]) -> None:
        prior = self.observed
        old = prior.snapshot if prior is not None else {"revision": 0, "components": []}
        value = {"schema_version": WORKER_RESOURCE_CONTRACT["schema_version"], "revision": old["revision"] + 1, "components": old["components"] + components}
        self.observed = validate(self.provider, value, prior)

    def torch(self, components: dict) -> None:
        batch = []
        for name, module in components.items():
            # First parameter only: no tensor readback, synchronization, full
            # graph traversal, package import, or configured-device inference.
            try:
                device = next(iter(module.parameters())).device
                backend, index = device.type, device.index
            except (AttributeError, StopIteration, TypeError) as exc:
                raise ResourceError(f"Cannot observe the loaded Speech component '{name}'.") from exc
            if backend == "mps" and index is None:
                index = 0
            batch.append({"component": name, "backend": backend, "device_index": index, "evidence": "torch-parameter"})
        self._commit(batch)

    def onnx(self, components: dict) -> None:
        batch = []
        for name, session in components.items():
            # The pinned Supertonic runtime owns CPU ONNX sessions. Inspect
            # the actual sessions once; never import Torch for this provider.
            if session.get_providers() != ["CPUExecutionProvider"]:
                raise ResourceError(f"Unsupported ONNX execution providers for '{name}'.")
            batch.append({"component": name, "backend": "cpu", "device_index": None, "evidence": "onnx-providers"})
        self._commit(batch)

    def response_update(self) -> dict:
        observed = self.observed
        if observed is None or observed.snapshot["revision"] == self._reported_revision:
            return {}
        self._reported_revision = observed.snapshot["revision"]
        return {"resources": observed.snapshot}
