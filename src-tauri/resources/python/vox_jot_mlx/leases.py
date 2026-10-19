"""One serialized MLX thread owns a bounded model and its session-local claims."""

from uuid import UUID


class ModelLeases:
    MAX_LEASES = 64

    def __init__(self, loader, dispose):
        self.loader = loader
        self.dispose = dispose
        self.source = None
        self.model = None
        self.leases = set()
        self.stream_lease = None
        self.failure = None

    @property
    def streaming(self):
        return self.stream_lease is not None

    def check_usable(self):
        if self.failure:
            raise RuntimeError(self.failure)

    @staticmethod
    def validate_id(lease_id):
        if not isinstance(lease_id, str) or str(UUID(lease_id)) != lease_id:
            raise ValueError("A canonical model lease ID is required.")

    def acquire(self, source, lease_id):
        self.check_usable()
        self.validate_id(lease_id)
        if not isinstance(source, str) or not source or len(source.encode()) > 4096:
            raise ValueError("A local model source is required.")
        if self.source is not None and self.source != source:
            raise RuntimeError("Release the current MLX model before preparing its replacement.")
        if lease_id not in self.leases and len(self.leases) >= self.MAX_LEASES:
            raise RuntimeError("The MLX model lease limit was reached.")
        if self.model is None:
            # Failed creation cannot publish a ready model or claim.
            try:
                model = self.loader(source)
            except Exception:
                self._dispose_resources()
                raise
            self.model, self.source = model, source
        self.leases.add(lease_id)

    def require(self, source, lease_id):
        self.check_usable()
        if self.model is None or self.source != source or lease_id not in self.leases:
            raise ValueError("This model lease ended. Prepare the model again.")
        return self.model

    def release(self, lease_id):
        self.check_usable()
        self.validate_id(lease_id)
        if lease_id == self.stream_lease:
            raise RuntimeError("The persistent decoder must drain before releasing its model.")
        self.leases.discard(lease_id)
        if not self.leases and self.model is not None:
            self.model, self.source = None, None
            self._dispose_resources()

    def begin_stream(self, source, lease_id):
        model = self.require(source, lease_id)
        if self.streaming:
            raise RuntimeError("Another persistent decoder is active.")
        self.stream_lease = lease_id
        return model

    def end_stream(self, lease_id):
        if self.stream_lease == lease_id:
            self.stream_lease = None

    def fail(self):
        # An uncertain GPU drain cannot become readiness. The process owner
        # must end this generation before preparing a replacement.
        self.failure = "The MLX runtime did not release its resources. Prepare MLX again."

    def _dispose_resources(self):
        try:
            self.dispose()
        except Exception as exc:
            self.fail()
            raise RuntimeError(self.failure) from exc

    def close(self):
        self.leases.clear()
        self.model, self.source = None, None
        self._dispose_resources()
