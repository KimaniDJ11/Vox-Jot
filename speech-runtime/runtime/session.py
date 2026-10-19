"""Private parent pipe and authenticated transport for the owned runtime."""

from __future__ import annotations

import json
import os
import secrets
import sys
from dataclasses import dataclass, field
from pathlib import Path
from typing import TextIO
from uuid import UUID

PROTOCOL = json.loads((Path(__file__).resolve().parents[1] / "protocol.json").read_text())
MAX_BOOTSTRAP_BYTES = 4096
SESSION_HEADER = "x-vox-jot-runtime-session"


@dataclass(frozen=True)
class RuntimeSession:
    session_id: str
    token: str = field(repr=False)

    @classmethod
    def read_parent(cls, pipe: TextIO) -> RuntimeSession:
        # The credential never appears in argv, environment variables, runtime
        # state, logs or the ready announcement. Only the parent owns this pipe.
        line = pipe.readline(MAX_BOOTSTRAP_BYTES + 1)
        if not line.endswith("\n") or len(line.encode("utf-8")) > MAX_BOOTSTRAP_BYTES:
            raise ValueError("Missing or oversized runtime session bootstrap.")
        try:
            payload = json.loads(line)
            session_id = payload["session_id"]
            token = payload["token"]
            if str(UUID(session_id)) != session_id:
                raise ValueError()
            if len(token) != 64 or any(character not in "0123456789abcdef" for character in token):
                raise ValueError()
            if type(payload["protocol_version"]) is not int or payload["protocol_version"] != PROTOCOL["protocol_version"]:
                raise ValueError()
        except (ValueError, TypeError, KeyError, AttributeError) as exc:
            raise ValueError("Invalid runtime session bootstrap.") from exc
        return cls(session_id, token)

    def accepts(self, authorization: str | None, session_id: str | None) -> bool:
        return secrets.compare_digest((authorization or "").encode("utf-8"), f"Bearer {self.token}".encode("ascii")) and secrets.compare_digest(
            (session_id or "").encode("utf-8"), self.session_id.encode("ascii")
        )

    def handshake(self, port: int) -> dict:
        return {
            **PROTOCOL,
            "session_id": self.session_id,
            "process_id": os.getpid(),
            "port": port,
        }


def parent_session() -> RuntimeSession:
    return RuntimeSession.read_parent(sys.stdin)
