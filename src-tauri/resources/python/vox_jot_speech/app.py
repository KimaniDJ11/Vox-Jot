from __future__ import annotations

import asyncio
from contextlib import suppress
import json
import socket
import sys
import threading
from contextlib import asynccontextmanager
from pathlib import Path
from typing import Any

from fastapi import FastAPI, HTTPException, Query, Request
from fastapi.responses import JSONResponse, Response
from pydantic import BaseModel

from .config import ENGINE_SPECS, EngineSpec, current_platform, load_runtime_config
from .layout import payload_root
from .binding import ModelBinding, RECEIPT_FILE
from .control_mapping import map_controls_for_engine, normalize_controls
from .profile_store import (
    ProfileStoreError,
    load_profile_from_store,
)
from .session import SESSION_HEADER, RuntimeSession, parent_session
from .worker_host import WorkerHost
from .preparation import PreparationCancelled


class BindingRequest(BaseModel):
    provider_id: str
    model_id: str
    model_path: str
    model_root: str
    model_generation: str

    def binding(self) -> ModelBinding:
        return ModelBinding(self.provider_id, self.model_id, Path(self.model_path), Path(self.model_root), self.model_generation)


class ModelAccessRequest(BaseModel):
    action: str
    provider_id: str
    model_id: str
    model_root: str
    revision: int


class PreparationRequest(BindingRequest):
    preparation_revision: int


class PreparationCancelRequest(BaseModel):
    provider_id: str
    model_id: str
    preparation_revision: int


class JobCloseRequest(BaseModel):
    job_revision: int


class SpeechRequest(BaseModel):
    job_final: bool = False
    job_revision: int
    model_binding: BindingRequest
    input: str | None = None
    text: str | None = None
    model: str | None = None
    voice: str | None = None
    locale: str | None = None
    language: str | None = None
    format: str = "wav"
    profile_id: str | None = None
    extra_controls: dict[str, Any] | None = None


class VoiceConversionRequest(BaseModel):
    job_revision: int
    model_binding: BindingRequest
    source_audio_path: str
    model: str | None = "openvoice"
    provider_id: str | None = "openvoice"
    profile_id: str
    tau: float = 0.3


config = load_runtime_config()
config.state_dir.mkdir(parents=True, exist_ok=True)
host = WorkerHost(config)

@asynccontextmanager
async def runtime_lifespan(application: FastAPI):
    session = getattr(application.state, "session", None)
    if session is None:
        raise RuntimeError("The Speech runtime requires an owned parent session.")
    print(json.dumps(session.handshake(application.state.port)), flush=True)
    async def retire_idle_workers():
        while True:
            await asyncio.sleep(1)
            await asyncio.to_thread(host.expire_idle)
    idle_task = asyncio.create_task(retire_idle_workers())
    try:
        yield
    finally:
        idle_task.cancel()
        try:
            with suppress(asyncio.CancelledError):
                await idle_task
        finally:
            await asyncio.to_thread(host.stop)


app = FastAPI(
    title="Vox Jot Speech Runtime",
    docs_url=None,
    redoc_url=None,
    openapi_url=None,
    lifespan=runtime_lifespan,
)


@app.middleware("http")
async def authenticate_owned_session(request: Request, call_next):
    session: RuntimeSession | None = getattr(app.state, "session", None)
    if session is None or not session.accepts(
        request.headers.get("authorization"), request.headers.get(SESSION_HEADER)
    ):
        return JSONResponse({"detail": "An authenticated runtime session is required."}, status_code=401)
    return await call_next(request)


@app.get("/runtime/session")
async def runtime_session() -> dict[str, Any]:
    return app.state.session.handshake(app.state.port)

def discover_model(spec: EngineSpec) -> Path | None:
    binding = host.bound_model_binding(spec)
    bound = binding.model_path if binding is not None else None
    if bound is not None:
        resolved = payload_root(spec, bound)
        if resolved is not None:
            return resolved
    for relative in spec.model_dirs:
        payload = payload_root(spec, config.model_store / relative)
        if payload is not None:
            return payload
    return None


def engine_for_provider(provider_id: str) -> EngineSpec | None:
    for spec in ENGINE_SPECS:
        if spec.provider_id == provider_id:
            return spec
    return None


def engine_for_model(model_id: str) -> EngineSpec | None:
    for spec in ENGINE_SPECS:
        if spec.model_id == model_id:
            return spec
    return None


def engine_for_request(provider_id: str | None = None, model_id: str | None = None) -> EngineSpec | None:
    if provider_id and model_id:
        for spec in ENGINE_SPECS:
            if spec.provider_id == provider_id and spec.model_id == model_id:
                return spec
        return None
    if model_id:
        spec = engine_for_model(model_id)
        if spec is not None:
            return spec
    if provider_id:
        return engine_for_provider(provider_id)
    return None


def engine_supports_voice_conversion(spec: EngineSpec) -> bool:
    return spec.supports_voice_conversion


def load_profile(profile_id: str | None) -> tuple[str | None, str | None]:
    return load_profile_from_store(config.profiles_dir, profile_id)


def inventory_binding(spec: EngineSpec, model_dir: Path) -> ModelBinding:
    bound = host.bound_model_binding(spec)
    # Inventory is background work. It must observe the receipt even when an
    # old worker at the same pathname still claims Ready.
    for root in (model_dir, *model_dir.parents):
        receipt = root / RECEIPT_FILE
        if receipt.exists():
            value = json.loads(receipt.read_text())
            binding = ModelBinding(spec.provider_id, spec.model_id, model_dir.resolve(), root.resolve(), value.get("generation", ""))
            binding.validate(spec)
            return binding
    if bound is not None and bound.model_path == model_dir:
        bound.validate(spec)
        return bound
    return ModelBinding(spec.provider_id, spec.model_id, model_dir, model_dir, "unprepared")


def model_readiness(spec: EngineSpec, model_dir: Path) -> tuple[str, list[str]]:
    try:
        binding = inventory_binding(spec, model_dir)
    except (OSError, ValueError):
        return "blocked", ["The installation identity is unavailable. Reinstall from Model Hub."]
    status, issues, _active = host.model_status(spec, binding)
    return status, issues


def catalog_payload() -> dict[str, Any]:
    providers = []
    models = []
    platform_id = current_platform()

    for spec in ENGINE_SPECS:
        model_dir = discover_model(spec)
        if model_dir is None:
            continue
        status, issues = model_readiness(spec, model_dir)
        try:
            binding = inventory_binding(spec, model_dir)
        except (OSError, ValueError):
            binding = None
        providers.append(
            {
                "id": spec.provider_id,
                "label": spec.label,
                "description": spec.description,
                "source_label": "Vox Jot managed runtime",
                "provider": {
                    "id": spec.provider_id,
                    "label": spec.label,
                    "engine_family": spec.engine_family,
                    "runtime_kind": "managed_sidecar",
                    "supported_platforms": [platform_id],
                    "license_label": spec.license_label,
                },
            }
        )
        models.append(
            {
                "id": spec.model_id,
                "provider_id": spec.provider_id,
                "label": spec.label,
                "description": spec.description,
                "source_label": "Local Vox Jot model store",
                "local_path": str(model_dir),
                "model_generation": binding.model_generation if binding else None,
                "supported_languages": list(spec.supported_languages),
                "capabilities": {
                    "supports_basic_tts": True,
                    "supports_voice_cloning": spec.supports_voice_cloning,
                    "supports_reference_transcript": spec.supports_voice_cloning,
                    "supports_instruction_prompt": spec.supports_instruction_prompt,
                    "supports_inline_tags": spec.supports_inline_tags,
                    "supports_preset_speakers": bool(spec.default_voice),
                    "supports_voice_design": False,
                    "supports_multilingual": len(spec.supported_languages) > 1
                    or "mul" in spec.supported_languages,
                    "supports_multi_speaker": True,
                    "supports_streaming": False,
                    "supports_audio_editing": False,
                },
                "readiness": {
                    "status": status,
                    "runtime_label": "Speech runtime",
                    "issues": issues,
                    "local_path": str(model_dir),
                    "active": host.model_status(spec, binding)[2] if binding is not None else False,
                },
                "style_controls": list(spec.style_controls),
            }
        )

    return {
        "providers": providers,
        "models": models,
    }


def resolve_target(request_body: SpeechRequest) -> tuple[EngineSpec, ModelBinding]:
    binding = request_body.model_binding.binding()
    controls = request_body.extra_controls or {}
    spec = engine_for_request(binding.provider_id, binding.model_id)
    if spec is None or (controls.get("provider_id") not in (None, spec.provider_id)) or (request_body.model not in (None, spec.model_id)) or (controls.get("model_id") not in (None, spec.model_id)):
        raise HTTPException(status_code=400, detail="The request does not match its canonical model binding.")
    return spec, binding


@app.get("/health")
async def health() -> dict[str, Any]:
    payload = catalog_payload()
    return {
        "status": "ok",
        "providers": len(payload["providers"]),
        "models": len(payload["models"]),
    }


@app.get("/listen/catalog")
async def listen_catalog() -> JSONResponse:
    return JSONResponse(catalog_payload())


@app.get("/listen/voices")
async def listen_voices(
    provider_id: str = Query(...), model_id: str = Query(...),
    model_path: str = Query(...), model_root: str = Query(...), model_generation: str = Query(...),
    job_revision: int = Query(...),
) -> JSONResponse:
    spec = engine_for_request(provider_id, model_id)
    if spec is None:
        raise HTTPException(status_code=400, detail="Unknown provider or model.")
    binding = ModelBinding(provider_id, model_id, Path(model_path), Path(model_root), model_generation)
    try:
        voices = await host.jobs.execute(job_revision, binding, lambda job: host.list_voices(spec, binding, job))
        headers = host.jobs.complete(job_revision)
    except PreparationCancelled as exc:
        raise HTTPException(status_code=409, detail=str(exc)) from exc
    except Exception as exc:
        raise HTTPException(status_code=500, detail=str(exc)) from exc
    return JSONResponse(voices, headers=headers)


@app.post("/listen/prepare")
async def listen_prepare(body: PreparationRequest) -> JSONResponse:
    spec = engine_for_request(body.provider_id, body.model_id)
    if spec is None:
        raise HTTPException(status_code=400, detail="Unknown provider or model.")
    def prepare():
        with host.preparations.begin(host._worker_key(spec), body.preparation_revision) as operation:
            operation.check()
            acknowledgment = host.warm_model(spec, body.binding(), operation)
            operation.check()
            return acknowledgment
    try:
        acknowledgment = await asyncio.to_thread(prepare)
    except PreparationCancelled as exc:
        raise HTTPException(status_code=409, detail=str(exc)) from exc
    except Exception as exc:
        raise HTTPException(status_code=500, detail=f"Failed to prepare {spec.provider_id}/{spec.model_id}: {exc}") from exc
    return JSONResponse({**acknowledgment, "preparation_revision": body.preparation_revision})


@app.post("/listen/cancel-preparation")
async def listen_cancel_preparation(body: PreparationCancelRequest) -> JSONResponse:
    spec = engine_for_request(body.provider_id, body.model_id)
    if spec is None:
        raise HTTPException(status_code=400, detail="Unknown provider or model.")
    try:
        # Control cannot queue behind a saturated preparation thread pool.
        # Signal the exact scope immediately, then wait asynchronously for its
        # real owner to publish drain. No process work runs on this event loop.
        active = host.preparations.cancel_now(host._worker_key(spec), body.preparation_revision)
        deadline = asyncio.get_running_loop().time() + 12
        while not all(operation.done.is_set() for operation in active):
            if asyncio.get_running_loop().time() >= deadline:
                raise RuntimeError("The cancelled Speech preparation has not drained. Its ownership is retained.")
            await asyncio.sleep(0.01)
    except Exception as exc:
        raise HTTPException(status_code=409, detail=str(exc)) from exc
    return JSONResponse({"status": "drained", "preparation_revision": body.preparation_revision})


@app.post("/listen/model-access")
async def listen_model_access(body: ModelAccessRequest) -> JSONResponse:
    spec = engine_for_request(body.provider_id, body.model_id)
    if spec is None:
        raise HTTPException(status_code=400, detail="Unknown provider or model.")
    try:
        # Process reaping belongs on a background thread; catalog/session HTTP
        # handling stays responsive while a different idle worker is retired.
        await asyncio.to_thread(host.model_access, spec, Path(body.model_root), body.revision, body.action)
    except Exception as exc:
        raise HTTPException(status_code=409, detail=str(exc)) from exc
    return JSONResponse({"action": body.action, "revision": body.revision})


@app.post("/listen/close-job")
async def listen_close_job(body: JobCloseRequest) -> JSONResponse:
    try:
        job = host.jobs.close_now(body.job_revision)
        deadline = asyncio.get_running_loop().time() + 12
        while not host.jobs.drained(body.job_revision, job):
            if asyncio.get_running_loop().time() >= deadline:
                raise RuntimeError("Speech job has not drained. Its ownership is retained.")
            await asyncio.sleep(0.01)
    except Exception as exc:
        raise HTTPException(status_code=409, detail=str(exc)) from exc
    return JSONResponse({"status": "drained", "job_revision": body.job_revision})


@app.post("/v1/audio/speech")
async def audio_speech(body: SpeechRequest) -> Response:
    text = (body.input or body.text or "").strip()
    if not text:
        raise HTTPException(status_code=400, detail="Speech input is empty.")
    if body.format.lower() != "wav":
        raise HTTPException(status_code=400, detail="Only WAV output is supported by the managed runtime.")

    spec, binding = resolve_target(body)
    selected_voice = body.voice
    profile_id = body.profile_id
    try:
        reference_audio_path, reference_transcript = load_profile(profile_id)
    except ProfileStoreError as exc:
        raise HTTPException(status_code=400, detail=str(exc)) from exc
    controls = normalize_controls(body.extra_controls)
    engine_controls = map_controls_for_engine(spec.provider_id, controls, spec.model_id)

    try:
        audio = await host.jobs.execute(
            body.job_revision, binding,
            lambda job: host.synthesize(spec, binding,
            {
                "text": text,
                "voice": selected_voice or spec.default_voice,
                "locale": body.locale or body.language,
                "speed": float(controls.get("tempo_rate", 1.0)),
                "controls": engine_controls,
                "normalized_controls": controls,
                "reference_audio_path": reference_audio_path,
                "reference_transcript": reference_transcript,
            }, job),
        )
        headers = host.jobs.complete(body.job_revision) if body.job_final else {}
    except PreparationCancelled as exc:
        raise HTTPException(status_code=409, detail=str(exc)) from exc
    except Exception as exc:
        raise HTTPException(
            status_code=500,
            detail=f"Synthesis failed for {spec.provider_id}/{spec.model_id}: {exc}",
        ) from exc

    return Response(content=audio, media_type="audio/wav", headers=headers)


@app.post("/v1/audio/voice-conversion")
async def audio_voice_conversion(body: VoiceConversionRequest) -> Response:
    source_audio_path = Path(body.source_audio_path).expanduser()
    if not source_audio_path.exists():
        raise HTTPException(status_code=404, detail="Source audio file was not found.")

    spec = engine_for_request(body.provider_id, body.model)
    if spec is None:
        raise HTTPException(status_code=400, detail="No voice changer model is selected.")
    if not engine_supports_voice_conversion(spec):
        raise HTTPException(status_code=400, detail=f"{spec.label} does not support voice changing.")

    binding = body.model_binding.binding()
    if (binding.provider_id, binding.model_id) != (spec.provider_id, spec.model_id):
        raise HTTPException(status_code=400, detail="The voice conversion binding does not match the requested model.")

    try:
        target_audio_path, _target_transcript = load_profile(body.profile_id)
    except ProfileStoreError as exc:
        raise HTTPException(status_code=400, detail=str(exc)) from exc
    if not target_audio_path:
        raise HTTPException(status_code=400, detail="Target voice profile needs reference audio first.")

    try:
        audio = await host.jobs.execute(
            body.job_revision, binding,
            lambda job: host.convert_voice(spec, binding,
            {
                "source_audio_path": str(source_audio_path),
                "target_audio_path": target_audio_path,
                "controls": {
                    "tau": max(0.0, min(1.0, float(body.tau))),
                },
            }, job),
        )
        headers = host.jobs.complete(body.job_revision)
    except PreparationCancelled as exc:
        raise HTTPException(status_code=409, detail=str(exc)) from exc
    except Exception as exc:
        raise HTTPException(
            status_code=500,
            detail=f"Voice conversion failed for {spec.provider_id}/{spec.model_id}: {exc}",
        ) from exc

    return Response(content=audio, media_type="audio/wav", headers=headers)


def main() -> None:
    import uvicorn

    # Bind before announcing readiness. The address belongs to this exact
    # child, so a healthy fixed-port listener can never be adopted or stopped.
    session = parent_session()
    listener = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    listener.bind(("127.0.0.1", 0))
    listener.listen(128)
    app.state.session = session
    app.state.port = listener.getsockname()[1]
    server = uvicorn.Server(uvicorn.Config(
        app,
        log_level="info",
        timeout_graceful_shutdown=1,
    ))

    def watch_parent():
        # The parent keeps this pipe open for the entire session. Parent exit
        # requests worker cleanup instead of leaving a fixed-port orphan.
        while sys.stdin.read(1):
            pass
        server.should_exit = True

    threading.Thread(target=watch_parent, name="owned-parent-pipe", daemon=True).start()
    try:
        server.run(sockets=[listener])
    finally:
        listener.close()


if __name__ == "__main__":
    main()
