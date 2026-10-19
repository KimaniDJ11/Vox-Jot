"""Owned warm MLX TTS with one execution thread and bounded idle retention."""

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
from fastapi.responses import JSONResponse, Response

from vox_jot_mlx.leases import ModelLeases
from vox_jot_mlx.lifecycle import dispose_model
from vox_jot_owned_pcm import read_bounded
from vox_jot_mlx_tts.loader import load_tts
from vox_jot_mlx_tts.options import GenerationOptions
from vox_jot_mlx_tts.render import render, voices

PROTOCOL = json.loads((Path(__file__).parent / "protocol.json").read_text())
IDLE_SECONDS = 30


class WarmModels(ModelLeases):
    def __init__(self, loader, dispose, idle=IDLE_SECONDS):
        super().__init__(loader, dispose)
        self.released_at = None
        self.idle = idle
        self.dependencies_root = None

    def expire(self):
        if (
            self.released_at is not None
            and not self.leases
            and time.monotonic() - self.released_at >= self.idle
        ):
            self.clear_cached()

    def clear_cached(self):
        self.model, self.source, self.released_at = None, None, None
        self._dispose_resources()

    def acquire(self, source, lease_id, dependencies_root=None):
        self.check_usable()
        self.validate_id(lease_id)
        if not isinstance(source, str) or not source or len(source.encode()) > 4096:
            raise ValueError("A local model source is required.")
        if dependencies_root is not None and (
            not isinstance(dependencies_root, str)
            or not dependencies_root
            or len(dependencies_root.encode()) > 4096
        ):
            raise ValueError("A local dependency store is required.")
        self.expire()
        if self.dependencies_root != dependencies_root and self.model is not None:
            if self.leases:
                raise RuntimeError(
                    "Release the model before changing its dependency store."
                )
            self.clear_cached()
        self.dependencies_root = dependencies_root
        if self.model is not None and self.source != source and not self.leases:
            self.clear_cached()
        super().acquire(source, lease_id)
        self.released_at = None

    def release(self, lease_id):
        self.check_usable()
        self.validate_id(lease_id)
        if lease_id == self.stream_lease:
            raise RuntimeError("The synthesis request must drain before release.")
        self.leases.discard(lease_id)
        if not self.leases and self.model is not None and self.released_at is None:
            self.released_at = time.monotonic()


def create_app(
    session,
    loader=load_tts,
    dispose=dispose_model,
    synthesize=render,
    idle=IDLE_SECONDS,
):
    def prepare(source):
        try:
            return loader(source, models.dependencies_root)
        except Exception as exc:
            stop_failed()
            raise RuntimeError(f"MLX model preparation failed: {exc}") from exc

    models = WarmModels(prepare, dispose, idle)

    async def control(request, maximum):
        try:
            body = json.loads(await read_bounded(request, maximum))
        except (ValueError, UnicodeError) as exc:
            raise HTTPException(400, "A valid JSON request is required.") from exc
        if not isinstance(body, dict):
            raise HTTPException(400, "A JSON request object is required.")
        return body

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
                json.dumps({**session.handshake(app.state.port), **PROTOCOL}),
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

    def stop_failed():
        models.fail()
        stop = getattr(app.state, "stop_failed_runtime", None)
        if stop:
            stop()

    @app.middleware("http")
    async def authenticate(request, call_next):
        if not session.accepts(
            request.headers.get("authorization"),
            request.headers.get("x-vox-jot-runtime-session"),
        ):
            return JSONResponse(
                {"detail": "Owned MLX TTS authorization is required."}, status_code=401
            )
        return await call_next(request)

    @app.get("/runtime/session")
    async def identity():
        return {**session.handshake(app.state.port), **PROTOCOL}

    @app.post("/runtime/models")
    async def operation(request: Request):
        try:
            body = await control(request, 8192)
            if body.get("action") == "acquire":
                models.acquire(
                    body.get("model"),
                    body.get("lease_id"),
                    body.get("dependencies_root"),
                )
            elif body.get("action") == "release":
                models.release(body.get("lease_id"))
            else:
                raise ValueError("Unknown model operation.")
        except (TypeError, ValueError) as exc:
            raise HTTPException(400, str(exc)) from exc
        except RuntimeError as exc:
            if models.failure:
                stop_failed()
            raise HTTPException(409, str(exc)) from exc
        return {
            "ready": models.model is not None,
            "leases": len(models.leases),
            "lease_id": body["lease_id"],
            "released": body["lease_id"] not in models.leases,
        }

    @app.post("/tts/voices")
    async def list_voices(request: Request):
        body = await control(request, 8192)
        try:
            model = models.require(body.get("model"), body.get("lease_id"))
        except (TypeError, ValueError, RuntimeError) as exc:
            raise HTTPException(409, str(exc)) from exc
        return {"voices": voices(model)}

    @app.post("/tts/synthesize")
    async def generate(request: Request):
        body = await control(request, 262144)
        lease_id = body.get("lease_id")
        acquired = False
        try:
            options = GenerationOptions.from_request(models.source, body.get("options"))
            model = models.begin_stream(body.get("model"), lease_id)
            acquired = True
        except (TypeError, ValueError, RuntimeError) as exc:
            if acquired:
                models.end_stream(lease_id)
            raise HTTPException(400, str(exc)) from exc
        try:
            # No executor migration: prepare, inference and disposal share
            # this one MLX event-loop thread. Cancellation revokes this exact
            # process in the native owner before its resource claim is freed.
            audio = synthesize(model, options)
            return Response(audio, media_type="audio/wav")
        except Exception as exc:
            # A failed GPU call is not a confirmed drain. Revoke readiness;
            # the native owner reaps this generation while holding admission.
            stop_failed()
            raise HTTPException(502, f"MLX synthesis failed: {exc}") from exc
        finally:
            models.end_stream(lease_id)

    return app


def main():
    core = Path(sys.argv[1])
    sys.path.insert(0, str(core))
    from runtime.session import parent_session
    import uvicorn

    session = parent_session()
    import espeakng_loader
    from phonemizer.backend.espeak.wrapper import EspeakWrapper

    EspeakWrapper.set_library(espeakng_loader.get_library_path())
    EspeakWrapper.set_data_path(espeakng_loader.get_data_path())
    listener = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    listener.bind(("127.0.0.1", 0))
    listener.listen(16)
    app = create_app(session)
    app.state.port, app.state.announce = listener.getsockname()[1], True
    server = uvicorn.Server(
        uvicorn.Config(
            app, log_level="warning", access_log=False, timeout_graceful_shutdown=1
        )
    )
    app.state.stop_failed_runtime = lambda: setattr(server, "should_exit", True)

    def watch_parent():
        while sys.stdin.read(1):
            pass
        server.should_exit = True

    threading.Thread(
        target=watch_parent, name="mlx-tts-parent-pipe", daemon=True
    ).start()
    try:
        server.run(sockets=[listener])
    finally:
        listener.close()


if __name__ == "__main__":
    main()
