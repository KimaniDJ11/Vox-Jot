"""Source-only bridge to the same native speaker owner used by the app.

Cargo builds the diagnostic, not the installed app. This is not an installed-app
acceptance path, a runtime installer, or a ranked benchmark.
"""
from __future__ import annotations
import json
import subprocess
from pathlib import Path

def run_polyvoice(audio: Path) -> dict:
    repo = Path(__file__).resolve().parents[1]
    built = subprocess.run([
        "cargo", "build", "--message-format=json", "--manifest-path", str(repo / "src-tauri/Cargo.toml"),
        "--bin", "vox-jot-speech-diagnostic",
    ], check=False, capture_output=True, text=True, timeout=900, cwd=repo)
    if built.returncode:
        raise RuntimeError((built.stderr or built.stdout).strip()[-4000:])
    artifacts = [json.loads(line) for line in built.stdout.splitlines() if line.startswith("{")]
    executable = next((item["executable"] for item in artifacts
        if item.get("reason") == "compiler-artifact" and item.get("target", {}).get("name") == "vox-jot-speech-diagnostic" and item.get("executable")), None)
    if executable is None:
        raise ValueError("Cargo did not produce the native speaker diagnostic.")
    result = subprocess.run([
        executable,
        "--audio", str(audio.resolve()), "--model-dir", str(repo / "src-tauri/resources/models/polyvoice"),
    ], check=False, capture_output=True, text=True, timeout=900, cwd=repo)
    if result.returncode:
        raise RuntimeError((result.stderr or result.stdout).strip()[-4000:])
    payload = json.loads(result.stdout)
    if payload.get("adapter") != "vox-jot-polyvoice-native" or payload.get("model_id") != "onnx-polyvoice-diarization" or payload.get("device") != "cpu":
        raise ValueError("The native speaker diagnostic returned an incompatible owner.")
    return payload
