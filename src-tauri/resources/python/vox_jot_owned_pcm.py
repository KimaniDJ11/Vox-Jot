"""One authenticated child, model and execution thread for speech PCM adapters."""

from __future__ import annotations

import asyncio
from contextlib import asynccontextmanager
import json
from pathlib import Path
import socket
import sys
import threading
import time

from fastapi import FastAPI, HTTPException, Request
from fastapi.responses import JSONResponse

from vox_jot_mlx.leases import ModelLeases

MAX_CONTROL_BYTES = 8192
IDLE_SECONDS = 30


class TranscriptBlocked(RuntimeError):
    """A confirmed, drained request could not produce a complete transcript."""


def model_key(source, backend, backends):
    if not isinstance(source, str) or not source or len(source.encode()) > 4096:
        raise ValueError("A local Speech model source is required.")
    if backend not in backends:
        raise ValueError("Unsupported Speech audio backend.")
    return json.dumps([backend, source], separators=(",", ":"))


class WarmModels(ModelLeases):
    def __init__(self, loader, dispose, idle):
        super().__init__(loader, dispose)
        self.released_at, self.idle = None, idle

    def fail(self):
        self.failure = "The Speech audio runtime failed to release its resources. Prepare Speech again."

    def clear_cached(self):
        self.model, self.source, self.released_at = None, None, None
        self._dispose_resources()

    def expire(self):
        if self.released_at is not None and not self.leases:
            if time.monotonic() - self.released_at >= self.idle:
                self.clear_cached()

    def acquire(self, source, lease_id):
        self.check_usable()
        self.validate_id(lease_id)
        self.expire()
        if self.model is not None and self.source != source and not self.leases:
            self.clear_cached()
        super().acquire(source, lease_id)
        self.released_at = None

    def release(self, lease_id, unload=False):
        self.check_usable()
        self.validate_id(lease_id)
        if lease_id == self.stream_lease:
            raise RuntimeError("The transcription must drain before model release.")
        self.leases.discard(lease_id)
        if not self.leases and self.model is not None:
            if unload:
                self.clear_cached()
            elif self.released_at is None:
                self.released_at = time.monotonic()


async def read_bounded(request, maximum):
    length = request.headers.get("content-length")
    if length is not None:
        try:
            if not 0 <= int(length) <= maximum:
                raise HTTPException(413, "The request is too large.")
        except ValueError as exc:
            raise HTTPException(400, "Invalid content length.") from exc
    parts, size = [], 0
    async for part in request.stream():
        size += len(part)
        if size > maximum:
            raise HTTPException(413, "The request is too large.")
        parts.append(part)
    return b"".join(parts)


def create_pcm_app(
    session,
    protocol,
    backends,
    loader,
    dispose,
    idle=IDLE_SECONDS,
    *,
    operation="transcription",
):
    if operation not in ("transcription", "diarization", "emotion"):
        raise ValueError("Unknown PCM operation.")
    maximum_pcm_bytes = protocol["max_pcm_samples"] * 4
    minimum_pcm_bytes = max(1, protocol.get("min_pcm_samples", 1)) * 4

    def key_for(source, backend):
        return model_key(source, backend, backends)

    def prepare(key):
        try:
            return loader(key)
        except Exception as exc:
            stop_failed()
            raise RuntimeError(f"Speech model preparation failed: {exc}") from exc

    models = WarmModels(prepare, dispose, idle)

    def stop_failed():
        models.fail()
        stop = getattr(app.state, "stop_failed_runtime", None)
        if stop:
            stop()

    async def expire_idle():
        while True:
            await asyncio.sleep(1)
            try:
                models.expire()
            except Exception:
                stop_failed()
                return

    @asynccontextmanager
    async def lifetime(app):
        if getattr(app.state, "announce", False):
            print(
                json.dumps({**session.handshake(app.state.port), **protocol}),
                flush=True,
            )
        maintenance = asyncio.create_task(expire_idle())
        try:
            yield
        finally:
            maintenance.cancel()
            models.close()

    app = FastAPI(lifespan=lifetime, docs_url=None, redoc_url=None, openapi_url=None)
    app.state.models = models

    @app.middleware("http")
    async def authenticate(request, call_next):
        if not session.accepts(
            request.headers.get("authorization"),
            request.headers.get("x-vox-jot-runtime-session"),
        ):
            return JSONResponse(
                {"detail": "Owned Speech authorization is required."}, status_code=401
            )
        return await call_next(request)

    @app.get("/runtime/session")
    async def identity():
        return {**session.handshake(app.state.port), **protocol}

    @app.post("/runtime/models")
    async def model_operation(request: Request):
        try:
            body = json.loads(await read_bounded(request, MAX_CONTROL_BYTES))
            if not isinstance(body, dict):
                raise ValueError("A model operation is required.")
            lease_id, action = body.get("lease_id"), body.get("action")
            if action == "acquire":
                models.acquire(
                    key_for(body.get("model"), body.get("backend")), lease_id
                )
            elif action == "release":
                unload = body.get("unload", False)
                if not isinstance(unload, bool):
                    raise ValueError("Invalid model release policy.")
                models.release(lease_id, unload)
            else:
                raise ValueError("Unknown model operation.")
        except HTTPException:
            raise
        except (ValueError, TypeError, UnicodeError) as exc:
            raise HTTPException(400, str(exc)) from exc
        except RuntimeError as exc:
            if models.failure:
                stop_failed()
                raise HTTPException(502, str(exc)) from exc
            raise HTTPException(409, str(exc)) from exc
        except Exception as exc:
            stop_failed()
            raise HTTPException(502, f"Speech preparation failed: {exc}") from exc
        return {
            "ready": models.model is not None,
            "leases": len(models.leases),
            "lease_id": lease_id,
            "released": action == "release" and lease_id not in models.leases,
        }

    endpoint = {
        "transcription": "/v1/audio/transcriptions/pcm",
        "diarization": "/v1/audio/diarization/pcm",
        "emotion": "/v1/audio/emotion/pcm",
    }[operation]

    @app.post(endpoint)
    async def pcm(
        request: Request,
        model: str,
        backend: str,
        lease_id: str,
        sample_rate: int = 16000,
        text_policy: str = "dictation",
        collect_segments: bool = False,
    ):
        if text_policy not in ("dictation", "provider_text"):
            raise HTTPException(400, "Unknown transcription text policy.")
        if sample_rate != 16000:
            raise HTTPException(400, "Speech requires the app's 16 kHz PCM.")
        try:
            key = key_for(model, backend)
            models.require(key, lease_id)
            if models.streaming:
                raise RuntimeError("A transcription still owns this model.")
        except ValueError as exc:
            raise HTTPException(400, str(exc)) from exc
        except RuntimeError as exc:
            if models.failure:
                stop_failed()
                raise HTTPException(503, str(exc)) from exc
            raise HTTPException(409, str(exc)) from exc
        data = await read_bounded(request, maximum_pcm_bytes)
        if len(data) < minimum_pcm_bytes or len(data) % 4:
            raise HTTPException(400, "Audio is too short or is not float32 PCM.")
        import numpy as np

        audio = np.frombuffer(data, dtype="<f4")
        if not np.isfinite(audio).all():
            raise HTTPException(400, "Audio contains non-finite samples.")
        owns_request = False
        try:
            # Revalidate after upload awaits; another completed operation may
            # have released/replaced the claim while the body was arriving.
            loaded = models.begin_stream(key, lease_id)
            owns_request = True
            started = time.perf_counter()
            if operation == "diarization":
                result = {"speaker_turns": loaded.diarize(audio)}
            elif operation == "emotion":
                result = {"emotion": loaded.classify(audio)}
            else:
                result = transcribe_result(loaded, audio, text_policy, collect_segments)
            return {
                **result,
                "lease_id": lease_id,
                "_vox_jot_timing_ms": {
                    "model_was_cached": True,
                    "model_load": 0,
                    "temp_wav_write": 0,
                    "inference": round((time.perf_counter() - started) * 1000, 3),
                },
            }
        except TranscriptBlocked as exc:
            raise HTTPException(422, str(exc)) from exc
        except ValueError as exc:
            if owns_request:
                stop_failed()
                raise HTTPException(502, f"Speech PCM inference failed: {exc}") from exc
            raise HTTPException(400, str(exc)) from exc
        except Exception as exc:
            stop_failed()
            raise HTTPException(502, f"Speech PCM inference failed: {exc}") from exc
        finally:
            if owns_request:
                models.end_stream(lease_id)

    def transcribe_result(loaded, audio, text_policy, collect_segments):
        structured = "timed-transcription" in protocol["capabilities"]
        result = (
            loaded.transcribe(audio, text_policy, collect_segments)
            if structured
            else loaded.transcribe(audio, text_policy)
            if "text-policy" in protocol["capabilities"]
            else loaded.transcribe(audio)
        )
        text = result["text"] if structured else result
        if not isinstance(text, str):
            raise RuntimeError("Speech did not return a transcript.")
        return {
            "text": text,
            **(
                {"segments": result["segments"]}
                if structured and collect_segments
                else {}
            ),
        }

    return app


def run(factory):
    core = Path(sys.argv[1])
    sys.path.insert(0, str(core))
    from runtime.session import parent_session
    import uvicorn

    session = parent_session()
    listener = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    listener.bind(("127.0.0.1", 0))
    listener.listen(16)
    app = factory(session)
    app.state.port, app.state.announce = listener.getsockname()[1], True
    server = uvicorn.Server(
        uvicorn.Config(
            app,
            log_level="warning",
            access_log=False,
            timeout_graceful_shutdown=1,
            ws_max_size=1024 * 1024,
        )
    )
    app.state.stop_failed_runtime = lambda: setattr(server, "should_exit", True)

    def watch_parent():
        while sys.stdin.read(1):
            pass
        server.should_exit = True

    threading.Thread(
        target=watch_parent, name="speech-parent-pipe", daemon=True
    ).start()
    try:
        server.run(sockets=[listener])
    finally:
        listener.close()
