from __future__ import annotations

import json
import os
import signal
import subprocess
import sys
import threading
import time
from dataclasses import asdict, dataclass, field
from pathlib import Path
from typing import Any
from uuid import uuid4

from .config import ENGINE_SPECS, EngineSpec, RuntimeConfig
from .binding import ModelBinding
from .jobs import Jobs
from .process_tree import tree_drained
from .process_liveness import Liveness, ChildProcess
from .preparation import Preparation, PreparationCancelled, Preparations
from .resources import ObservedResources, ResourceError, validate as validate_resources
from .environments import Environments, EnvironmentLease
from .provider_environment import plan as environment_plan

WORKER_RESPONSE_TIMEOUT_SECS = 120
PROCESS_SHUTDOWN_TIMEOUT_SECS = 5
WORKER_IDLE_TIMEOUT_SECS = 30


@dataclass
class WorkerProcess:
    process: subprocess.Popen[str]
    lock: threading.Lock
    engine: str
    stderr_path: Path | None = None
    binding: ModelBinding | None = None
    drain_failed: bool = False
    retired: bool = False
    # Execution advances a revision under the existing graph lock. Only the
    # background watcher reads the clock or owns an idle deadline.
    activity_revision: int = 0
    idle_revision: int | None = None
    idle_since: float | None = None
    worker_id: str = field(default_factory=lambda: str(uuid4()))
    resources: ObservedResources | None = None
    environment: EnvironmentLease | None = None
    _liveness: object = field(init=False, default=None)
    _drain_lock: object = field(default_factory=threading.Lock)

    def __post_init__(self):
        # Injectable process ports serve source tests; production always owns
        # a real Popen and a cached, non-reaping exit observation.
        if isinstance(self.process, ChildProcess):
            self._liveness = Liveness(self.process)

    def running(self):
        if self._liveness is not None:
            return self._liveness.running()
        return self.process.poll() is None


class WorkerHost:
    def __init__(self, config: RuntimeConfig):
        self.config = config
        self.runtime_root = Path(__file__).resolve().parent
        self.environments = Environments(self.config.state_dir / "environments")
        self.engines_dir = self.config.state_dir / "engines"
        self._workers: dict[str, WorkerProcess] = {}
        self._global_lock = threading.Lock()
        self._closed = False
        self._generation = 0
        self._model_states = {}
        self._model_locks = {self._worker_key(spec): threading.RLock() for spec in ENGINE_SPECS}
        self._mutations: dict[str, tuple[int, Path | None]] = {}
        self._provider_locks = {spec.provider_id: threading.Lock() for spec in ENGINE_SPECS}
        self.preparations = Preparations()
        self.jobs = Jobs()

    def stop(self) -> None:
        self._closed = True
        self.preparations.stop()
        self.jobs.stop()
        self._generation += 1
        self._model_states.clear()
        with self._global_lock:
            workers = list(self._workers.values())
        errors = []
        for worker in workers:
            try:
                self._drop_worker(worker)
            except Exception as exc:
                errors.append(exc)
        try:
            self.preparations.drain()
        except Exception as exc:
            errors.append(exc)
        try:
            self.jobs.drain()
        except Exception as exc:
            errors.append(exc)
        if errors:
            raise RuntimeError("A Speech worker did not drain; its ownership was retained.") from errors[0]

    def _child_env(self) -> dict[str, str]:
        env = os.environ.copy()
        for key in ("VIRTUAL_ENV", "UV_ACTIVE", "PYTHONHOME", "PYTHONPATH", "PYTHONUSERBASE", "__PYVENV_LAUNCHER__"):
            env.pop(key, None)
        for key in tuple(env):
            if key.startswith("PIP_"):
                env.pop(key)
        env["PIP_CONFIG_FILE"] = os.devnull
        env["PYTHONNOUSERSITE"] = "1"
        env["PYTHONDONTWRITEBYTECODE"] = "1"
        return env

    def _openvoice_package_source(self, model_dir: Path) -> Path:
        candidates = (
            model_dir,
            model_dir / "OpenVoice",
            model_dir / "openvoice",
            self.config.model_store / "OpenVoice" / "OpenVoice",
            self.config.model_store / "openvoice" / "openvoice",
        )
        for candidate in candidates:
            if (candidate / "pyproject.toml").exists() or (candidate / "setup.py").exists():
                return candidate
        return model_dir

    def _chatterbox_package_source(self, model_dir: Path) -> Path:
        candidates = (
            model_dir,
            self.config.model_store / "chatterbox",
            self.config.model_store / "Chatterbox",
            model_dir.parent / "chatterbox",
            model_dir.parent / "Chatterbox",
        )
        for candidate in candidates:
            if (candidate / "pyproject.toml").exists() or (candidate / "setup.py").exists():
                return candidate
        return model_dir

    def model_status(self, spec: EngineSpec, binding: ModelBinding) -> tuple[str, list[str], bool]:
        state = self._model_states.get(self._worker_key(spec))
        if state is None or state[3] != binding:
            return "installed", ["The model is installed. Select it to prepare speech."], False
        phase, active, process, _binding = state
        worker = self._workers.get(self._worker_key(spec))
        if process is not None and (worker is None or worker.process is not process or not worker.running()):
            return "failed", ["The model worker stopped. Retry preparation."], False
        issues = ["The model failed to load. Retry preparation."] if phase == "failed" else []
        return phase, issues, active

    def bound_model_binding(self, spec: EngineSpec) -> ModelBinding | None:
        key = self._worker_key(spec)
        worker = self._workers.get(key)
        state = self._model_states.get(key)
        return worker.binding if worker is not None else state[3] if state is not None else None

    def model_access(self, spec: EngineSpec, root: Path, revision: int, action: str) -> None:
        if self._closed:
            raise RuntimeError("The Speech worker host has stopped.")
        key = self._worker_key(spec)
        if action not in ("retire", "restore", "commit") or revision < 1 or not root.is_absolute():
            raise ValueError("Invalid model access request.")
        if action != "retire":
            # A timed-out retire request must never arrive later and reopen a
            # completed/rolled-back mutation. One bounded revision per pair.
            with self._global_lock:
                current = self._mutations.get(key, (0, None))
                if revision >= current[0]:
                    self._mutations[key] = (revision, None)
            return
        if self.jobs.root_claimed(spec.provider_id, spec.model_id, root):
            raise RuntimeError("A prepared Speech job still owns this model. Retry after it drains.")
        gate = self._model_locks[key]
        if not gate.acquire(blocking=False):
            raise RuntimeError("The model is still preparing. Retry after it finishes.")
        try:
            current = self._mutations.get(key, (0, None))
            if revision < current[0] or (revision == current[0] and current[1] is None):
                raise RuntimeError("The model mutation is stale or already closed.")
            worker = self._workers.get(key)
            if worker is not None and worker.binding is not None and worker.binding.model_root == root:
                if self.jobs.claimed(worker.binding):
                    raise RuntimeError("A prepared Speech job still owns this model. Retry after it drains.")
                if not worker.lock.acquire(blocking=False):
                    raise RuntimeError("The model is still in use. Retry after speech finishes.")
                try:
                    self._drop_worker(worker)
                    self._model_states.pop(key, None)
                finally:
                    worker.lock.release()
            with self._global_lock:
                current = self._mutations.get(key, (0, None))
                if revision < current[0] or (revision == current[0] and current[1] is None):
                    raise RuntimeError("The model mutation was closed while retiring.")
                self._mutations[key] = (revision, root)
        finally:
            gate.release()

    def prepare(self, spec: EngineSpec, binding: ModelBinding, preparation: Preparation) -> EnvironmentLease:
        source = binding.model_path
        if spec.provider_id == "openvoice":
            source = self._openvoice_package_source(source)
        elif spec.provider_id == "chatterbox":
            source = self._chatterbox_package_source(source)
        recipe = environment_plan(spec, binding, source)
        env = self._child_env()
        def build(python):
            preparation.run([sys.executable, "-m", "venv", "--without-pip", str(python.parent.parent)], env=env)
            preparation.run([sys.executable, "-m", "pip", "--python", str(python), "install", *recipe.bootstrap], env=env)
            recipe.install(python, preparation, env)
        return self.environments.prepare(recipe, preparation, build)

    def _worker_key(self, spec: EngineSpec) -> str:
        return f"{spec.provider_id}:{spec.model_id}"

    def ensure_worker(self, spec: EngineSpec, binding: ModelBinding, preparation: Preparation | None = None) -> WorkerProcess:
        key = self._worker_key(spec)
        # A warm chunk keeps its existing path: no setup registry, watcher,
        # import probe, disk discovery or extra network operation.
        worker = self._workers.get(key)
        if not self._closed and worker is not None and worker.binding == binding and worker.running():
            return worker
        if preparation is None:
            with self.preparations.begin(key) as cold:
                return self.ensure_worker(spec, binding, cold)
        with preparation.locked(self._model_locks[key]):
            if self._closed:
                raise RuntimeError("The Speech worker host has stopped.")
            if self._mutations.get(key, (0, None))[1] == binding.model_root:
                raise RuntimeError("The model generation was retired. Select the model again.")
            worker = self._workers.get(key)
            if worker and worker.running():
                if worker.binding == binding:
                    return worker
                if self.jobs.claimed(worker.binding):
                    raise RuntimeError("A prepared Speech job still owns the prior model generation.")
                if not worker.lock.acquire(blocking=False):
                    raise RuntimeError("The prior model is still in use. Retry preparation after playback finishes.")
                worker.lock.release()
            elif worker is not None:
                self._drop_worker(worker)
            binding.validate(spec)
            environment, process, transferred = None, None, False
            try:
                with preparation.locked(self._provider_locks[spec.provider_id]):
                    if self.preparations.provider_blocked(spec.provider_id) or self.jobs.provider_blocked(spec.provider_id):
                        raise RuntimeError("A dependency process has not drained. Restart Speech before retrying.")
                    environment = self.prepare(spec, binding, preparation)
                preparation.check()
                if self._closed:
                    raise RuntimeError("The Speech worker host has stopped.")
                worker_logs_dir = self.engines_dir / "worker-logs"
                worker_logs_dir.mkdir(parents=True, exist_ok=True)
                stderr_path = worker_logs_dir / f"{key.replace(':', '_')}.stderr.log"
                process = environment.spawn(
                    [str(environment.python), "-m", "vox_jot_speech.worker_tree", str(stderr_path),
                     "--provider-id", spec.provider_id, "--model-id", spec.model_id,
                     "--model-dir", str(binding.model_path), "--state-dir", str(self.config.state_dir),
                     "--profiles-dir", str(self.config.profiles_dir or "")],
                    cwd=self.runtime_root.parent, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=None,
                    start_new_session=os.name != "nt",
                    creationflags=subprocess.CREATE_NEW_PROCESS_GROUP if os.name == "nt" else 0,
                    text=True, bufsize=1,
                    env={**self._child_env(), **({"HF_HUB_OFFLINE": "1", "TRANSFORMERS_OFFLINE": "1"} if spec.provider_id == "vibevoice" else {})},
                )
                preparation.retain_child(process)
                preparation.check()
                # Keep the old usable worker/environment through failed setup.
                # Never hold its inference lock while building dependencies.
                worker = self._workers.get(key)
                if worker is not None:
                    if self.jobs.claimed(worker.binding):
                        raise RuntimeError("A prepared Speech job still owns the prior model generation.")
                    if not worker.lock.acquire(blocking=False):
                        raise RuntimeError("The prior model is still in use. Retry preparation after playback finishes.")
                    try:
                        self._drop_worker(worker)
                    finally:
                        worker.lock.release()

                worker = WorkerProcess(process, threading.Lock(), key, stderr_path=stderr_path, binding=binding, environment=environment)
                with self._global_lock:
                    if self._closed:
                        raise RuntimeError("The Speech worker host has stopped.")
                    self._workers[key] = worker
                    preparation.child_drained(process)
                    transferred = True
                return worker
            except BaseException:
                if process is not None and not transferred:
                    self._terminate_process(process)
                    for stream in (process.stdin, process.stdout):
                        if stream is not None:
                            stream.close()
                    preparation.child_drained(process)
                raise
            finally:
                if environment is not None and not transferred:
                    if preparation.has_children() or preparation.poisoned:
                        self.environments.retain_undrained(environment)
                    else:
                        environment.close()

    def _execute_model(self, spec: EngineSpec, binding: ModelBinding, action: str, payload: dict | None = None, preparation: Preparation | None = None, job=None) -> dict:
        if self._closed:
            raise RuntimeError("The Speech worker host has stopped.")
        generation = self._generation
        key = self._worker_key(spec)
        prior = self._model_states.get(key)
        announcement = None
        if prior is None or (prior[3] == binding and self.model_status(spec, binding)[0] not in ("ready", "preparing")):
            announcement = ("preparing", False, None, binding)
            self._model_states[key] = announcement
        worker = None
        executing = False
        try:
            if job is not None and job.worker is not None and (self._workers.get(key) is not job.worker or not job.worker.running()):
                if not job.worker.retired:
                    self._drop_worker(job.worker)
                raise RuntimeError("The prepared Speech graph stopped. Start a new speech job.")
            worker = self.ensure_worker(spec, binding, preparation) if preparation is not None else self.ensure_worker(spec, binding)
            with (preparation.locked(worker.lock) if preparation is not None else worker.lock):
                if generation != self._generation or self._workers.get(key) is not worker:
                    raise RuntimeError("The model preparation was cancelled.")
                try:
                    if job is not None:
                        if job.worker is not None and job.worker is not worker:
                            raise RuntimeError("The prepared Speech graph changed during this job.")
                        job.worker = worker
                    current = self._model_states.get(key)
                    loaded = current is not None and current[0] == "ready" and current[2] is worker.process and current[3] == binding
                    if loaded and action == "warm":
                        return self._ready_ack(worker)
                    executing = True
                    self._model_states[key] = ("ready" if loaded else "preparing", loaded and action != "warm", worker.process, binding)
                    request = {"action": action}
                    if payload is not None:
                        request["payload"] = payload
                    response = self._send(worker, request, response_timeout_secs=WORKER_RESPONSE_TIMEOUT_SECS, **({"preparation": preparation} if preparation is not None else {}))
                    if generation != self._generation or self._workers.get(key) is not worker:
                        raise RuntimeError("The model preparation was cancelled.")
                    # Only a validated observation can first publish Ready.
                    # Reuse that proof until this exact graph reports a change;
                    # warm audio chunks add no repeated resource validation.
                    if "resources" in response or not loaded:
                        self._accept_resources(worker, spec, action, response)
                    self._model_states[key] = ("ready" if loaded or action in ("warm", "synthesize") else "installed", False, worker.process, binding)
                    return self._ready_ack(worker) if action == "warm" else response
                except Exception as error:
                    if job is not None and executing:
                        job.uncertain = worker.drain_failed or worker.running()
                    if generation == self._generation and self._workers.get(key) is worker:
                        self._model_states[key] = ("installed" if isinstance(error, PreparationCancelled) else "failed", False, worker.process, binding)
                        if spec.provider_id == "vibevoice" or isinstance(error, ResourceError):
                            # Retire under the same execution lock, before a
                            # queued request can inherit a partial tensor graph.
                            self._drop_worker(worker)
                        if job is not None and executing and not worker.drain_failed and not worker.running():
                            job.uncertain = False
                    raise
                finally:
                    # Includes cached warm acknowledgments and failed/cancelled
                    # requests. No clock, I/O or new lock on a warm chunk.
                    worker.activity_revision += 1
        except Exception as error:
            current = self._model_states.get(key)
            if generation == self._generation:
                if isinstance(error, PreparationCancelled):
                    if current is announcement or (executing and current is not None and worker is not None and current[2] is worker.process and self._workers.get(key) is not worker):
                        self._model_states[key] = ("installed", False, None, binding)
                elif worker is None and (current is None or current is announcement):
                    self._model_states[key] = ("failed", False, None, binding)
            raise

    def expire_idle(self, now: float | None = None) -> None:
        """Bound every unclaimed graph's residency, without joining active work.

        The deadline begins when maintenance observes an unchanged, unclaimed
        graph. A job pins it across playback gaps, not just during execution.
        """
        if self._closed:
            return
        now = time.monotonic() if now is None else now
        with self._global_lock:
            candidates = list(self._workers.items())
        for key, worker in candidates:
            # Active/queued jobs bypass even maintenance's graph-lock attempt.
            # Recheck after admission for claims arriving during this snapshot.
            if self.jobs.claimed(worker.binding):
                worker.idle_since = None
                continue
            gate = self._model_locks[key]
            if not gate.acquire(blocking=False):
                worker.idle_since = None
                continue
            try:
                if not worker.lock.acquire(blocking=False):
                    worker.idle_since = None
                    continue
                try:
                    if self._workers.get(key) is not worker:
                        continue
                    if self.jobs.claimed(worker.binding):
                        worker.idle_since = None
                        continue
                    if worker.idle_since is None or worker.idle_revision != worker.activity_revision:
                        worker.idle_revision = worker.activity_revision
                        worker.idle_since = now
                        continue
                    if now - worker.idle_since < WORKER_IDLE_TIMEOUT_SECS:
                        continue
                    try:
                        self._drop_worker(worker)
                    except Exception:
                        # Failed reaping retains the exact process/environment
                        # claim. Bound retries too; do not hammer it every tick.
                        worker.idle_since = now
                        self._model_states[key] = ("failed", False, worker.process, worker.binding)
                        print("The idle Speech worker did not drain; its ownership was retained.", file=sys.stderr, flush=True)
                    else:
                        self._model_states.pop(key, None)
                finally:
                    worker.lock.release()
            finally:
                gate.release()

    @staticmethod
    def _ready_ack(worker: WorkerProcess) -> dict:
        # Called under the exact graph lock, including the cached warm path.
        # No lookup after releasing that lock can substitute another worker.
        if worker.resources is None or not worker.resources.tts_ready or worker.binding is None:
            raise ResourceError("The Speech worker has no loaded resource observation.")
        return {"status": "ready", "provider_id": worker.binding.provider_id, "model_id": worker.binding.model_id,
                "model_binding": {key: str(value) for key, value in asdict(worker.binding).items()},
                "worker_id": worker.worker_id, "resources": worker.resources.snapshot}

    @staticmethod
    def _accept_resources(worker: WorkerProcess, spec: EngineSpec, action: str, response: dict) -> None:
        if "resources" in response:
            worker.resources = validate_resources(spec.provider_id, response["resources"], worker.resources)
        # Metadata-only voice inventories cannot establish loaded readiness.
        if action in ("warm", "synthesize") and (worker.resources is None or not worker.resources.tts_ready):
            raise ResourceError("The Speech worker did not observe all required speech components.")
        if action == "convert_voice" and (worker.resources is None or not worker.resources.conversion_ready):
            raise ResourceError("The Speech worker did not observe all required conversion components.")

    def warm_model(self, spec: EngineSpec, binding: ModelBinding, preparation: Preparation | None = None) -> dict:
        return self._execute_model(spec, binding, "warm", preparation=preparation)

    def synthesize(self, spec: EngineSpec, binding: ModelBinding, payload: dict[str, Any], job=None) -> bytes:
        response = self._execute_model(spec, binding, "synthesize", payload, preparation=job.operation if job is not None else None, job=job)
        output_path = Path(response["output_path"])
        try:
            audio = output_path.read_bytes()
            if spec.provider_id == "vibevoice":
                from .vibevoice import validate_audio
                validate_audio(audio)
            return audio
        finally:
            output_path.unlink(missing_ok=True)

    def convert_voice(self, spec: EngineSpec, binding: ModelBinding, payload: dict[str, Any], job=None) -> bytes:
        response = self._execute_model(spec, binding, "convert_voice", payload, preparation=job.operation if job is not None else None, job=job)
        output_path = Path(response["output_path"])
        try:
            return output_path.read_bytes()
        finally:
            output_path.unlink(missing_ok=True)

    def list_voices(
        self,
        spec: EngineSpec,
        binding: ModelBinding,
        job,
    ) -> list[dict[str, Any]]:
        response = self._execute_model(spec, binding, "list_voices", preparation=job.operation, job=job)
        return list(response.get("voices") or [])

    def _collect_worker_detail(
        self,
        worker: WorkerProcess,
        ignored_lines: list[str] | None = None,
    ) -> str:
        stderr = ""
        if worker.stderr_path is not None and worker.stderr_path.exists():
            try:
                stderr = worker.stderr_path.read_text(encoding="utf-8")[-4000:].strip()
            except Exception:
                stderr = ""
        ignored = "\n".join(ignored_lines or []).strip()
        return stderr or ignored

    def _terminate_process(self, process: subprocess.Popen[str]) -> None:
        group = None
        pid = getattr(process, "pid", None)
        reaped = type(process.returncode) is int
        if os.name != "nt" and type(pid) is int:
            if reaped:
                # Never kill by a PID already reaped by poll(). Probe absence
                # only; PID reuse can delay cleanup but cannot kill a stranger.
                try:
                    os.killpg(pid, 0)
                except ProcessLookupError:
                    tree_drained(pid)
                    return
                raise RuntimeError("A stopped worker's group has not proved drain. Its ownership is retained.")
            try:
                if os.getpgid(pid) == pid:
                    group = pid
            except ProcessLookupError:
                pass
        # Preserve the unreaped leader while stopping its exact owned group.
        if group is not None:
            try:
                os.killpg(group, signal.SIGKILL)
            except ProcessLookupError:
                pass
            except PermissionError:
                # Darwin can report EPERM for a dying group. The exact child
                # and group must still prove drain below.
                process.wait(timeout=PROCESS_SHUTDOWN_TIMEOUT_SECS)
        if not reaped:
            try:
                process.terminate()
                process.wait(timeout=PROCESS_SHUTDOWN_TIMEOUT_SECS)
            except Exception:
                try:
                    process.kill()
                    process.wait(timeout=PROCESS_SHUTDOWN_TIMEOUT_SECS)
                except Exception as exc:
                    raise RuntimeError("The owned Speech worker did not terminate. Its model files remain reserved.") from exc
        if group is not None:
            deadline = time.monotonic() + PROCESS_SHUTDOWN_TIMEOUT_SECS
            while True:
                try:
                    os.killpg(group, 0)
                except ProcessLookupError:
                    break
                if time.monotonic() >= deadline:
                    raise RuntimeError("The Speech worker process group has not drained. Its ownership is retained.")
                time.sleep(0.005)
            tree_drained(group)

    def _drop_worker(self, worker: WorkerProcess) -> None:
        with worker._drain_lock:
            # Never retire the model binding before its actual process has drained.
            try:
                self._terminate_process(worker.process)
            except BaseException:
                worker.drain_failed = True
                self.jobs.worker_uncertain(worker)
                raise
            if worker._liveness is not None:
                worker._liveness.finish()
            worker.drain_failed = False
            with self._global_lock:
                current = self._workers.get(worker.engine)
                if current is worker:
                    self._workers.pop(worker.engine, None)

            try:
                if worker.process.stdin is not None:
                    worker.process.stdin.close()
            except Exception:
                pass
            try:
                if worker.process.stdout is not None:
                    worker.process.stdout.close()
            except Exception:
                pass
            worker.retired = True
            self.jobs.worker_drained(worker)
            if worker.environment is not None:
                worker.environment.close()
                worker.environment = None

    def _readline_with_timeout(
        self,
        worker: WorkerProcess,
        timeout_secs: float,
        preparation: Preparation | None = None,
    ) -> str | None:
        if worker.process.stdout is None:
            raise RuntimeError("Speech worker stdout pipe is not available.")

        result: dict[str, str] = {}
        error_holder: dict[str, BaseException] = {}

        def read_line() -> None:
            try:
                result["line"] = worker.process.stdout.readline()
            except BaseException as exc:  # pragma: no cover - pipe failure path
                error_holder["error"] = exc

        reader = threading.Thread(target=read_line, daemon=True)
        reader.start()
        if preparation is None:
            reader.join(timeout_secs)
        else:
            deadline = time.monotonic() + timeout_secs
            while reader.is_alive() and time.monotonic() < deadline:
                if preparation.cancelled.is_set():
                    self._drop_worker(worker)
                    reader.join(1)
                    if reader.is_alive():
                        raise RuntimeError("The cancelled model response reader did not drain.")
                    raise PreparationCancelled()
                reader.join(min(0.05, max(0, deadline - time.monotonic())))
        if reader.is_alive():
            return None
        if "error" in error_holder:
            raise RuntimeError(str(error_holder["error"]))
        return result.get("line", "")

    def _send(
        self,
        worker: WorkerProcess,
        message: dict[str, Any],
        *,
        response_timeout_secs: float | None = None,
        preparation: Preparation | None = None,
    ) -> dict[str, Any]:
        if worker.process.stdin is None or worker.process.stdout is None:
            raise RuntimeError("Speech worker pipes are not available.")
        timeout_secs = float(
            response_timeout_secs
            if response_timeout_secs is not None
            else WORKER_RESPONSE_TIMEOUT_SECS
        )
        deadline = time.monotonic() + max(0.0, timeout_secs)
        try:
            worker.process.stdin.write(json.dumps(message) + "\n")
            worker.process.stdin.flush()
        except Exception as exc:
            self._drop_worker(worker)
            raise RuntimeError(
                f"Failed to send request to speech worker '{worker.engine}': {exc}"
            ) from exc

        ignored_lines: list[str] = []
        while True:
            remaining = deadline - time.monotonic()
            line = (
                self._readline_with_timeout(worker, remaining, preparation)
                if remaining > 0.0
                else None
            )
            if line is None:
                detail = self._collect_worker_detail(worker, ignored_lines)
                self._drop_worker(worker)
                raise RuntimeError(
                    detail
                    or f"Speech worker '{worker.engine}' timed out waiting for a response."
                )
            if not line:
                detail = self._collect_worker_detail(worker, ignored_lines)
                self._drop_worker(worker)
                raise RuntimeError(
                    detail or f"Speech worker '{worker.engine}' exited unexpectedly."
                )

            stripped = line.strip()
            if not stripped:
                continue

            try:
                response = json.loads(stripped)
            except json.JSONDecodeError:
                ignored_lines.append(stripped)
                continue

            if not response.get("ok"):
                if response.get("error_kind") == "environment" and worker.environment is not None:
                    self.environments.invalidate(worker.environment)
                self._drop_worker(worker)
                raise RuntimeError(response.get("error") or "Speech worker failed.")
            return response
