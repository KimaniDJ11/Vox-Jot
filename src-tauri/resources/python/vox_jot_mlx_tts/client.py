"""MLX TTS diagnostics use the same owned worker and model claims as Vox Jot."""

import json
from uuid import uuid4
from vox_jot_owned_client import OwnedClient


class Client(OwnedClient):
    def __init__(self, python, adapter, core, expected_core):
        super().__init__(python, adapter, core, expected_core, "vox_jot_mlx_tts.app")
        self.source, self.lease_id, self.dependencies_root = None, None, None

    def prepare(self, source, dependencies_root, timeout=300):
        source, dependencies_root = str(source), str(dependencies_root)
        if self.process.poll() is not None:
            raise RuntimeError("The owned MLX worker ended. Prepare a new session.")
        if self.source == source and self.dependencies_root == dependencies_root:
            return
        try:
            if self.lease_id:
                state = json.loads(
                    self.call(
                        "runtime/models",
                        {"action": "release", "lease_id": self.lease_id},
                        timeout=5,
                    )
                )
                if (
                    state.get("lease_id") != self.lease_id
                    or state.get("released") is not True
                ):
                    raise RuntimeError("MLX model release was not confirmed.")
            self.source, self.lease_id, self.dependencies_root = None, None, None
            lease = str(uuid4())
            state = json.loads(
                self.call(
                    "runtime/models",
                    {
                        "action": "acquire",
                        "lease_id": lease,
                        "model": source,
                        "dependencies_root": dependencies_root,
                    },
                    timeout=timeout,
                )
            )
            if (
                state.get("ready") is not True
                or state.get("leases", 0) == 0
                or state.get("lease_id") != lease
            ):
                raise RuntimeError("The owned MLX model was not ready.")
            self.source, self.lease_id, self.dependencies_root = (
                source,
                lease,
                dependencies_root,
            )
        except BaseException:
            self.close()
            raise

    def synthesize(self, options, timeout=300):
        try:
            return self.call(
                "tts/synthesize",
                {"model": self.source, "lease_id": self.lease_id, "options": options},
                timeout=timeout,
            )
        except BaseException:
            # Uncertain generation is never replayed into another process.
            self.close()
            raise
