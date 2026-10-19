"""The shared PCM owner and persistent MLX decoder run on one MLX thread."""

from __future__ import annotations

import asyncio
import base64
import inspect
import json
from pathlib import Path
import time

from fastapi import WebSocket, WebSocketDisconnect

from vox_jot_mlx.models import load_stt
from vox_jot_mlx.lifecycle import dispose_model
from vox_jot_owned_pcm import create_pcm_app, model_key, run

PROTOCOL = json.loads((Path(__file__).parent / "protocol.json").read_text())


def drain_decoder(stream):
    synchronize = getattr(stream, "synchronize", None)
    if synchronize:
        synchronize()
    else:
        import mlx.core as mx

        mx.synchronize()


def create_app(session, loader=load_stt, dispose=dispose_model, drain=drain_decoder):
    def prepare(key):
        _, source = json.loads(key)
        return loader(source)

    app = create_pcm_app(session, PROTOCOL, ("mlx",), prepare, dispose)
    models = app.state.models

    @app.websocket("/v1/realtime")
    async def realtime(websocket: WebSocket):
        # A websocket upgrade is authenticated before accept or model access.
        if not session.accepts(
            websocket.headers.get("authorization"),
            websocket.headers.get("x-vox-jot-runtime-session"),
        ):
            await websocket.close(code=1008)
            return
        source, lease_id = (
            websocket.query_params.get("model"),
            websocket.query_params.get("lease_id"),
        )
        backend = websocket.query_params.get("backend")
        key = None
        stream = None
        owns_stream = False
        stream_closed = False
        completed_text = None
        cancel_requested = False
        disconnected = False
        error_message = None
        await websocket.accept()
        try:
            if models.streaming:
                raise RuntimeError("Another persistent decoder is active.")
            key = model_key(source, backend, ("mlx",))
            loaded = models.require(key, lease_id).model
            if not callable(getattr(loaded, "create_streaming_session", None)):
                raise ValueError(
                    "This model does not support persistent transcription."
                )
            kwargs = {"temperature": 0.0}
            if (
                "transcription_delay_ms"
                in inspect.signature(loaded.create_streaming_session).parameters
            ):
                kwargs["transcription_delay_ms"] = None
            stream = loaded.create_streaming_session(**kwargs)
            if stream.input_sample_rate != 16000:
                raise ValueError(
                    "This decoder does not accept the app's 16 kHz stream."
                )
            models.begin_stream(key, lease_id)
            owns_stream = True
            parts = []
            await websocket.send_json(
                {"type": "session.created", "session": {"model": source}}
            )

            async def decode(limit):
                for delta in stream.step(max_decode_tokens=limit):
                    parts.append(delta)
                    await websocket.send_json(
                        {
                            "type": "conversation.item.input_audio_transcription.delta",
                            "delta": delta,
                        }
                    )

            while True:
                # Idle/crashed clients cannot retain a decoder indefinitely.
                raw = await asyncio.wait_for(websocket.receive_text(), timeout=90)
                if len(raw.encode()) > 1024 * 1024:
                    raise ValueError("The streaming message is too large.")
                message = json.loads(raw)
                if not isinstance(message, dict):
                    raise ValueError("A streaming operation is required.")
                kind = message.get("type")
                if kind == "session.update":
                    config = message.get("session") or {}
                    audio = (config.get("audio") or {}).get("input") or {}
                    if (
                        config.get("model", source) != source
                        or audio.get("turn_detection") is not None
                    ):
                        raise ValueError(
                            "The model and manual commit policy are fixed for this decoder."
                        )
                    if (audio.get("format") or {}).get("rate", 16000) != 16000:
                        raise ValueError("Streaming input must use 16 kHz PCM.")
                    await websocket.send_json(
                        {"type": "session.updated", "session": {"model": source}}
                    )
                elif kind == "input_audio_buffer.append":
                    import numpy as np

                    data = base64.b64decode(message.get("audio", ""), validate=True)
                    if len(data) % 2:
                        raise ValueError("Streaming audio must be int16 PCM.")
                    if data:
                        stream.feed(
                            np.frombuffer(data, dtype="<i2").astype(np.float32)
                            / 32768.0
                        )
                        await decode(8)
                elif kind == "input_audio_buffer.commit":
                    stream.close()
                    stream_closed = True
                    deadline = time.monotonic() + 90
                    while not stream.done:
                        if time.monotonic() >= deadline:
                            raise RuntimeError(
                                "The persistent decoder did not drain in time."
                            )
                        await decode(16)
                    completed_text = "".join(parts)
                    return
                elif kind == "session.cancel":
                    cancel_requested = True
                    return
                else:
                    raise ValueError("Unknown streaming operation.")
        except WebSocketDisconnect:
            disconnected = True
        except Exception as exc:
            error_message = str(exc)
        finally:
            try:
                if stream is not None:
                    if not stream_closed:
                        stream.close()
                    if completed_text is None:
                        # Cancel/error retains the resource claim until any
                        # uninterruptible MLX work has drained. Completed
                        # decoding already evaluated its final token; it gets
                        # no additional GPU wait on the stop-to-text path.
                        drain(stream)
                    else:
                        synchronize = getattr(stream, "synchronize", None)
                        if synchronize:
                            synchronize()
                    stream = None
            except Exception:
                models.fail()
                error_message = models.failure
                # The native owner observes pipe EOF and revokes all handles.
                # It reaps this exact process, with a bounded graceful window.
                stop = getattr(app.state, "stop_failed_runtime", None)
                if stop:
                    stop()
            else:
                if owns_stream:
                    models.end_stream(lease_id)
            if not disconnected:
                try:
                    if error_message:
                        await websocket.send_json(
                            {"type": "error", "error": {"message": error_message}}
                        )
                        await websocket.close(code=1011)
                    elif cancel_requested:
                        await websocket.send_json(
                            {"type": "session.closed", "lease_id": lease_id}
                        )
                        await websocket.close()
                    elif completed_text is not None:
                        await websocket.send_json(
                            {
                                "type": "conversation.item.input_audio_transcription.completed",
                                "transcript": completed_text,
                                "lease_id": lease_id,
                            }
                        )
                        await websocket.close()
                except (RuntimeError, WebSocketDisconnect):
                    pass

    return app


if __name__ == "__main__":
    run(create_app)
