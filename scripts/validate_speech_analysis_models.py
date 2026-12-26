#!/usr/bin/env python3
"""Validate Vox Jot speech-analysis model adapters.

Reads app-managed profile receipts and local canonical model contracts. Native
Polyvoice also executes its real owner. No developer environment, PATH model
CLI, implicit model download, or repeated no-op repair attempt is used.
Prepared files are not inference or installed-app acceptance evidence.
"""

from __future__ import annotations

import argparse
import json
import os
import platform
import subprocess
import sys
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Callable

MAX_ATTEMPTS = 1


@dataclass(frozen=True)
class ModelCheck:
    model_id: str
    task: str
    engine: str


@dataclass
class AttemptResult:
    attempt: int
    ok: bool
    message: str
    elapsed_ms: int


@dataclass
class ModelReport:
    model_id: str
    task: str
    engine: str
    status: str
    attempts: list[AttemptResult] = field(default_factory=list)


MODEL_CHECKS: tuple[ModelCheck, ...] = (
    ModelCheck('granite-speech-4-1-2b', 'asr', 'owned_transformers'),
    ModelCheck('cohere-transcribe-03-2026', 'asr', 'owned_transformers'),
    ModelCheck('higgs-audio-v3-stt', 'asr', 'transformers'),
    ModelCheck('mlx-qwen3-asr-0.6b', 'asr', 'mlx_audio'),
    ModelCheck('mlx-qwen3-asr', 'asr', 'mlx_audio'),
    ModelCheck('mlx-fireredasr2-aed', 'asr', 'mlx_audio'),
    ModelCheck('mlx-vibevoice-asr-bf16', 'asr', 'mlx_audio'),
    ModelCheck('mlx-nemotron-asr-streaming-0.6b', 'asr', 'mlx_audio'),
    ModelCheck('mlx-mega-asr', 'asr', 'mlx_audio'),
    ModelCheck('pyannote-community-1', 'diarization', 'pyannote'),
    ModelCheck('pyannote-3-1', 'diarization', 'pyannote'),
    ModelCheck('mlx-sortformer-4spk-v1', 'diarization', 'mlx_audio'),
    ModelCheck('mlx-sortformer-4spk-v2-1', 'diarization', 'mlx_audio'),
    ModelCheck('reverb-diarization-v2', 'diarization', 'reverb'),
    ModelCheck('whisper-diarization', 'asr_diarization', 'whisper_diarization'),
    ModelCheck('onnx-polyvoice-diarization', 'diarization', 'onnx_runtime'),
)


def polyvoice_ready() -> tuple[bool, str]:
    # This diagnostic invokes the actual compiled native owner, not an installed
    # CLI/PATH probe or a Python dependency heuristic. Silence proves load/execute
    # and honest zero turns; speech quality is a separate full-suite gate.
    import tempfile
    import wave
    from native_speaker_diagnostic import run_polyvoice
    try:
        with tempfile.TemporaryDirectory(prefix="vox-jot-native-speaker-") as temp:
            audio = Path(temp) / "silence.wav"
            with wave.open(str(audio), "wb") as writer:
                writer.setnchannels(1); writer.setsampwidth(2); writer.setframerate(16000)
                writer.writeframes(bytes(512 * 2))
            payload = run_polyvoice(audio)
        return True, f"Native Polyvoice {payload['adapter_version']} executed on {payload['device']} (source diagnostic)."
    except Exception as exc:
        return False, str(exc)


def speech_analysis_model_root() -> Path:
    if root := os.environ.get("VOX_JOT_SPEECH_ANALYSIS_MODEL_ROOT"):
        return Path(root).expanduser()
    if platform.system() == "Darwin":
        return Path.home() / "Library" / "Application Support" / "com.iriedinamik.voxjot" / "models" / "speech-analysis"
    return Path.home() / ".local" / "share" / "com.iriedinamik.voxjot" / "models" / "speech-analysis"


def stt_model_root() -> Path:
    if root := os.environ.get("VOX_JOT_STT_MODEL_ROOT"):
        return Path(root).expanduser()
    if platform.system() == "Darwin":
        return Path.home() / "Library" / "Application Support" / "com.iriedinamik.voxjot" / "models" / "stt"
    return Path.home() / ".local" / "share" / "com.iriedinamik.voxjot" / "models" / "stt"


SHARED_STT_MODEL_PATHS = {
    "higgs-audio-v3-stt": "Higgs/bosonai/higgs-audio-v3-stt",
    "mlx-qwen3-asr-0.6b": Path("MLX/mlx-community/Qwen3-ASR-0.6B-8bit"),
    "mlx-qwen3-asr": Path("MLX/mlx-community/Qwen3-ASR-1.7B-8bit"),
    "mlx-fireredasr2-aed": Path("MLX/mlx-community/FireRedASR2-AED-mlx"),
    "mlx-vibevoice-asr-bf16": Path("MLX/mlx-community/VibeVoice-ASR-bf16"),
    "mlx-nemotron-asr-streaming-0.6b": Path("MLX/mlx-community/nemotron-3.5-asr-streaming-0.6b"),
    "mlx-mega-asr": Path("MLX/mlx-community/Mega-ASR-8bit"),
}


def has_safetensors_weights(model_dir: Path) -> bool:
    if (model_dir / "model.safetensors").exists():
        return True
    if not (model_dir / "model.safetensors.index.json").exists():
        return False
    return any(model_dir.glob("model-*.safetensors"))


def downloaded_model_ready(model_id: str) -> tuple[bool, str]:
    model_dir = speech_analysis_model_root() / model_id
    if model_id in SHARED_STT_MODEL_PATHS:
        model_dir = stt_model_root() / SHARED_STT_MODEL_PATHS[model_id]
    required_files = {
        "higgs-audio-v3-stt": (
            "config.json",
            "generation_config.json",
            "model-00001-of-00002.safetensors",
            "model-00002-of-00002.safetensors",
            "model.safetensors.index.json",
            "tokenizer.json",
            "tokenizer_config.json",
        ),
        "mlx-qwen3-asr-0.6b": ("config.json",),
        "mlx-qwen3-asr": ("config.json",),
        "mlx-fireredasr2-aed": (
            "cmvn.json",
            "config.json",
            "dict.txt",
            "model.safetensors",
            "train_bpe1000.model",
        ),
        "mlx-vibevoice-asr-bf16": ("config.json",),
        "mlx-nemotron-asr-streaming-0.6b": ("config.json",),
        "mlx-mega-asr": ("config.json",),
        "mlx-sortformer-4spk-v1": ("config.json", "model.safetensors"),
        "mlx-sortformer-4spk-v2-1": ("config.json", "model.safetensors"),
    }
    required = required_files.get(model_id)
    if (
        model_id in SHARED_STT_MODEL_PATHS
        and required
        and all((model_dir / file_name).exists() for file_name in required)
        and has_safetensors_weights(model_dir)
    ):
        return True, f"model weights downloaded at {model_dir}"
    if required and all((model_dir / file_name).exists() for file_name in required):
        return True, f"model weights downloaded at {model_dir}"
    if model_dir.exists() and any(model_dir.iterdir()):
        missing = [
            file_name
            for file_name in required or ()
            if not (model_dir / file_name).exists()
        ]
        detail = f"; missing required files: {', '.join(missing)}" if missing else ""
        return False, f"download_required: incomplete model directory at {model_dir}{detail}"
    return False, f"download_required: runtime ready, but model weights are not downloaded at {model_dir}"


# Diagnostic routing describes prepared owners; it never decides product
# availability or infers capability from labels. Native catalog/installer
# consolidation remains the staged model-manifest boundary.
PREPARED_PROFILES = {
    "owned_transformers": ("vox_jot_transformers_asr", "transformers-asr-runtime", "validate_source"),
    "transformers": ("vox_jot_higgs", "higgs-audio-runtime", None),
    "mlx_audio": ("vox_jot_mlx", "mlx-stt-runtime", None),
    "pyannote": ("vox_jot_pyannote", "pyannote-runtime", "prepare_config"),
    "reverb": ("vox_jot_pyannote", "pyannote-runtime", "prepare_config"),
    "whisper_diarization": ("vox_jot_whisperx", "whisperx-runtime", "validate_source"),
}


def owned_pcm_readiness(check: ModelCheck, diagnostic_core_root: Path | None = None) -> tuple[bool, str]:
    """Validate product receipts/files, never import a developer model runtime."""
    import hashlib
    root = Path(__file__).resolve().parents[1]
    module, profile, validate_function = PREPARED_PROFILES[check.engine]
    adapter = root / "src-tauri/resources/python" / module
    protocol = json.loads((adapter / "protocol.json").read_text())
    if platform.system() == "Darwin":
        data = Path.home() / "Library/Application Support/com.iriedinamik.voxjot"
    elif platform.system() == "Windows":
        data = Path(os.environ.get("APPDATA", str(Path.home()))) / "com.iriedinamik.voxjot"
    else:
        data = Path.home() / ".local/share/com.iriedinamik.voxjot"
    environment = data / profile / protocol["adapter_version"] / "environment"
    executable = "Scripts/python.exe" if platform.system() == "Windows" else "bin/python"
    python = environment / executable
    try:
        receipt = json.loads((environment / "prepared.json").read_text())
        expected_core = json.loads((root / "speech-runtime/protocol.json").read_text())
        core = Path(receipt["core_root"]).resolve()
        managed_runtime_root = (data / "models/tts/runtime").resolve()
        if diagnostic_core_root is not None:
            if core != diagnostic_core_root.resolve():
                raise ValueError("diagnostic core does not match the receipt")
        elif not core.is_relative_to(managed_runtime_root):
            return False, "The prepared profile uses a non-default core; normal managed readiness is unverified. Supply --diagnostic-core-root only for explicit source diagnostics."
        expected_requirements = hashlib.sha256((adapter / "requirements.txt").read_bytes()).hexdigest()
        if (not python.is_file()
            or receipt["adapter_version"] != protocol["adapter_version"]
            or receipt["core_version"] != expected_core["adapter_version"]
            or receipt["requirements_sha256"] != expected_requirements
            or json.loads((core / "protocol.json").read_text()) != expected_core):
            raise ValueError("prepared runtime receipt mismatch")
    except (OSError, ValueError, KeyError):
        return False, "Prepare the owned model environment through Model Hub."
    if validate_function is None:
        return downloaded_model_ready(check.model_id)
    script = (f"from {module}.models import {validate_function} as validate; "
              "import sys; validate(sys.argv[1],sys.argv[2])")
    result = subprocess.run(
        [str(python), "-c", script, check.model_id,
         str(speech_analysis_model_root() / check.model_id)],
        cwd=adapter.parent,
        env={**os.environ, "PYTHONDONTWRITEBYTECODE": "1"},
        capture_output=True, text=True, timeout=30,
    )
    if result.returncode:
        return False, "download_required: canonical model files are incomplete; install through Model Hub."
    return True, "Product environment prepared and native model files verified; inference is a separate gate."


def readiness_check(check: ModelCheck, diagnostic_core_root: Path | None = None) -> tuple[bool, str]:
    if check.model_id == "onnx-polyvoice-diarization":
        return polyvoice_ready()
    return owned_pcm_readiness(check, diagnostic_core_root)


AdapterCheck = Callable[[ModelCheck], tuple[bool, str]]


def validate_model(check: ModelCheck, adapter_check: AdapterCheck) -> ModelReport:
    attempts: list[AttemptResult] = []

    started = time.monotonic()
    try:
        ok, message = adapter_check(check)
    except Exception as error:
        ok, message = False, str(error)
    elapsed_ms = int((time.monotonic() - started) * 1000)
    attempts.append(AttemptResult(1, ok, message, elapsed_ms))
    if ok:
        status = "ready" if check.model_id == "onnx-polyvoice-diarization" else "prepared"
    elif message.startswith("download_required:"):
        status = "download_required"
    else:
        status = "blocked"

    return ModelReport(
        model_id=check.model_id,
        task=check.task,
        engine=check.engine,
        status=status,
        attempts=attempts,
    )


def encode_report(reports: list[ModelReport], diagnostic_core_root: Path | None = None) -> dict:
    return {
        "generated_at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "max_attempts": MAX_ATTEMPTS,
        "python": sys.version,
        "platform": platform.platform(),
        "device": None,
        "evidence_tier": "readiness",
        "ranking_eligible": False,
        "diagnostic_core_override": str(diagnostic_core_root) if diagnostic_core_root else None,
        "inference_required_for_device_and_quality": True,
        "models": [
            {
                "model_id": report.model_id,
                "task": report.task,
                "engine": report.engine,
                "status": report.status,
                "attempts": [
                    {
                        "attempt": attempt.attempt,
                        "ok": attempt.ok,
                        "message": attempt.message,
                        "elapsed_ms": attempt.elapsed_ms,
                    }
                    for attempt in report.attempts
                ],
            }
            for report in reports
        ],
    }


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--model",
        action="append",
        dest="models",
        help="Model id to validate. Repeat to validate multiple models. Defaults to all.",
    )
    parser.add_argument(
        "--output",
        default="reports/speech-analysis-validation.json",
        help="Path for the JSON validation report.",
    )
    parser.add_argument("--diagnostic-core-root", type=Path)
    return parser.parse_args()


def main() -> int:
    args = parse_args()
    selected = set(args.models or [])
    checks = [check for check in MODEL_CHECKS if not selected or check.model_id in selected]
    missing_requested = selected.difference({check.model_id for check in MODEL_CHECKS})
    if missing_requested:
        print(f"Unknown model id(s): {', '.join(sorted(missing_requested))}", file=sys.stderr)
        return 2

    reports = [validate_model(check, lambda check: readiness_check(check, args.diagnostic_core_root)) for check in checks]
    output = Path(args.output)
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(json.dumps(encode_report(reports, args.diagnostic_core_root), indent=2), encoding="utf-8")

    blocked = [report.model_id for report in reports if report.status == "blocked"]
    pending_download = [report.model_id for report in reports if report.status == "download_required"]
    print(f"Wrote validation report to {output}")
    if pending_download:
        print(f"Download required: {', '.join(pending_download)}")
    if blocked:
        print(f"Blocked: {', '.join(blocked)}")
    return 1 if blocked or pending_download else 0


if __name__ == "__main__":
    raise SystemExit(main())
