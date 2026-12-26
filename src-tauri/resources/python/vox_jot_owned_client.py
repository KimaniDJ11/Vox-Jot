"""Shared diagnostic transport for the exact private owned adapter protocol."""

from collections import deque
import hashlib
import json
import os
from pathlib import Path
import queue
import secrets
import signal
import subprocess
import threading
import urllib.error
import urllib.request
from uuid import uuid4


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None


def validate_core(core, expected_core):
    core = Path(core)
    if (
        json.loads((core / "protocol.json").read_text()) != expected_core
        or not (core / ".python/bin/python3").is_file()
    ):
        raise RuntimeError("The app-managed Python core does not match this app.")
    return core


def prepared_core(python, adapter, expected_core):
    """Use the app's preparation receipt, never filesystem enumeration order."""
    adapter = Path(adapter)
    protocol = json.loads((adapter / "protocol.json").read_text())
    profile = adapter / "environment.json"
    environment_version = (json.loads(profile.read_text())["version"] if profile.is_file() else protocol["adapter_version"])
    # Keep the venv location: resolving its Python symlink loses the receipt.
    receipt = json.loads((Path(python).parent.parent / "prepared.json").read_text())
    core = validate_core(receipt["core_root"], expected_core)
    expected = {
        "adapter_version": environment_version,
        "requirements_sha256": hashlib.sha256((adapter / "requirements.txt").read_bytes()).hexdigest(),
        "core_version": expected_core["adapter_version"],
        "core_root": str(core),
    }
    if receipt != expected:
        raise RuntimeError("The speech preparation receipt does not match this app. Prepare through Model Hub.")
    return core


class OwnedClient:
    def __init__(self, python, adapter, core, expected_core, module):
        core = validate_core(core, expected_core)
        self.protocol = json.loads((Path(adapter) / "protocol.json").read_text())
        self.session_id, token = str(uuid4()), secrets.token_hex(32)
        self.headers = {
            "authorization": "Bearer " + token,
            "x-vox-jot-runtime-session": self.session_id,
        }
        self.opener = urllib.request.build_opener(
            urllib.request.ProxyHandler({}), NoRedirect()
        )
        self.process = None
        self.readers = []
        self.errors = deque(maxlen=64)
        environment = dict(os.environ)
        for key in [
            "PYTHONHOME",
            "PYTHONPATH",
            "PYTHONUSERBASE",
            "__PYVENV_LAUNCHER__",
        ]:
            environment.pop(key, None)
        environment.update(
            PYTHONNOUSERSITE="1",
            PYTHONDONTWRITEBYTECODE="1",
            PYTHONUNBUFFERED="1",
            HF_HUB_OFFLINE="1",
            TRANSFORMERS_OFFLINE="1",
        )
        try:
            self.process = subprocess.Popen(
                [str(python), "-m", module, str(core)],
                cwd=Path(adapter).parent,
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                env=environment,
                start_new_session=True,
            )
            self.process.stdin.write(
                json.dumps(
                    {
                        "protocol_version": 1,
                        "session_id": self.session_id,
                        "token": token,
                    }
                ).encode()
                + b"\n"
            )
            self.process.stdin.flush()
            ready = queue.Queue(maxsize=1)

            def output():
                ready.put(self.process.stdout.readline(8193))
                while self.process.stdout.read(8192):
                    pass

            def errors():
                while data := self.process.stderr.read(8192):
                    self.errors.append(data)

            self.readers = [
                threading.Thread(target=output, daemon=True),
                threading.Thread(target=errors, daemon=True),
            ]
            for reader in self.readers:
                reader.start()
            line = ready.get(timeout=60)
            if len(line) > 8192 or not line.endswith(b"\n"):
                raise RuntimeError(
                    "The owned speech worker did not announce a bounded session."
                )
            state = json.loads(line)
            self.execution_device = state.get("execution_device")
            if "execution-device" in self.protocol.get("capabilities", []) and self.execution_device not in ("cpu", "cuda", "mps"):
                raise RuntimeError("The owned speech worker did not identify its execution resource.")
            if (
                state.get("process_id") != self.process.pid
                or state.get("session_id") != self.session_id
                or not 1 <= state.get("port", 0) <= 65535
            ):
                raise RuntimeError("The owned speech worker identity did not match.")
            if any(state.get(key) != value for key, value in self.protocol.items()):
                raise RuntimeError("The owned speech worker protocol did not match.")
            self.url = f"http://127.0.0.1:{state['port']}/"
            identity = json.loads(self.call("runtime/session", None, timeout=2))
            if identity != state:
                raise RuntimeError("The owned speech worker handshake did not match.")
        except BaseException:
            self.close()
            raise

    def call(self, path, body, timeout=300):
        return self.call_raw(
            path,
            json.dumps(body).encode() if body is not None else None,
            "application/json",
            timeout,
        )

    def call_raw(self, path, body, content_type, timeout=300):
        if not 1 <= timeout <= 3600:
            raise ValueError("A bounded speech request timeout is required.")
        if self.process.poll() is not None:
            raise RuntimeError("The owned speech worker ended. Prepare a new session.")
        from urllib.parse import urljoin, urlsplit

        url = urljoin(self.url, path)
        own, destination = urlsplit(self.url), urlsplit(url)
        if (destination.scheme, destination.netloc) != (own.scheme, own.netloc):
            raise ValueError(
                "Owned adapter operations must retain their private address."
            )
        request = urllib.request.Request(
            url, data=body, headers={**self.headers, "content-type": content_type}
        )
        try:
            with self.opener.open(request, timeout=timeout) as response:
                data = response.read(64 * 1024 * 1024 + 1)
                if len(data) > 64 * 1024 * 1024:
                    raise RuntimeError("Speech output exceeded its limit.")
                return data
        except urllib.error.HTTPError as exc:
            raise RuntimeError(
                f"Speech request failed ({exc.code}): {exc.read(1500).decode(errors='replace')}"
            ) from exc

    def close(self):
        if self.process is None:
            return
        if self.process.poll() is None:
            try:
                self.process.stdin.close()
                self.process.wait(timeout=2)
            except (OSError, subprocess.TimeoutExpired):
                if self.process.poll() is None:
                    os.killpg(self.process.pid, signal.SIGKILL)
                self.process.wait()
        for reader in self.readers:
            reader.join(timeout=1)
        for stream in [self.process.stdout, self.process.stderr]:
            if stream:
                stream.close()
