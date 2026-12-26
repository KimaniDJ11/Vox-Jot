#!/usr/bin/env python3
"""Run the speaker-isolation fixture through speech-analysis diarization adapters."""

from __future__ import annotations

import argparse
import json
import os
import platform
import sys
import time
import wave
from functools import lru_cache
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

# Diagnostic imports must not add disposable bytecode to bundled resources.
sys.dont_write_bytecode = True


DEFAULT_MODELS = (
    "pyannote-community-1",
    "pyannote-3-1",
    "mlx-sortformer-4spk-v1",
    "mlx-sortformer-4spk-v2-1",
    "reverb-diarization-v2",
    "whisper-diarization",
    "onnx-polyvoice-diarization",
)


def default_model_root() -> Path:
    if platform.system() == "Darwin":
        return (
            Path.home()
            / "Library"
            / "Application Support"
            / "com.iriedinamik.voxjot"
            / "models"
            / "speech-analysis"
        )
    return (
        Path.home()
        / ".local"
        / "share"
        / "com.iriedinamik.voxjot"
        / "models"
        / "speech-analysis"
    )


def interval_overlap(start_a: int, end_a: int, start_b: int, end_b: int) -> int:
    return max(0, min(end_a, end_b) - max(start_a, start_b))


def optimal_cluster_map(
    predicted_speakers: list[str],
    truth_speakers: list[str],
    overlap_by_pair: dict[tuple[str, str], int],
) -> dict[str, str]:
    """Maximize overlap with a one-to-one speaker mapping."""

    @lru_cache(maxsize=None)
    def solve(predicted_index: int, used_truth_mask: int) -> tuple[int, tuple[int, ...]]:
        if predicted_index == len(predicted_speakers):
            return 0, ()
        best_score, best_assignment = solve(predicted_index + 1, used_truth_mask)
        best_assignment = (-1, *best_assignment)
        predicted = predicted_speakers[predicted_index]
        for truth_index, truth in enumerate(truth_speakers):
            bit = 1 << truth_index
            if used_truth_mask & bit:
                continue
            tail_score, tail_assignment = solve(predicted_index + 1, used_truth_mask | bit)
            candidate_score = overlap_by_pair.get((predicted, truth), 0) + tail_score
            candidate_assignment = (truth_index, *tail_assignment)
            if candidate_score > best_score or (
                candidate_score == best_score and candidate_assignment < best_assignment
            ):
                best_score = candidate_score
                best_assignment = candidate_assignment
        return best_score, best_assignment

    if not predicted_speakers or not truth_speakers:
        return {}
    _, assignment = solve(0, 0)
    return {
        predicted: truth_speakers[truth_index]
        for predicted, truth_index in zip(predicted_speakers, assignment)
        if truth_index >= 0
    }


def score_turns(
    predicted_turns: list[dict[str, Any]],
    truth_turns: list[dict[str, Any]],
) -> dict[str, Any]:
    total_truth_ms = sum(int(turn["end_ms"]) - int(turn["start_ms"]) for turn in truth_turns)
    if total_truth_ms <= 0:
        raise ValueError("truth fixture has no speech duration")

    overlap_by_pair: dict[tuple[str, str], int] = {}
    for predicted in predicted_turns:
        predicted_speaker = str(predicted.get("speaker_id", "UNKNOWN"))
        for truth in truth_turns:
            truth_speaker = str(truth["speaker_id"])
            overlap = interval_overlap(
                int(predicted["start_ms"]),
                int(predicted["end_ms"]),
                int(truth["start_ms"]),
                int(truth["end_ms"]),
            )
            if overlap:
                key = (predicted_speaker, truth_speaker)
                overlap_by_pair[key] = overlap_by_pair.get(key, 0) + overlap

    predicted_speakers = sorted({str(turn.get("speaker_id", "UNKNOWN")) for turn in predicted_turns})
    truth_speakers = sorted({str(turn["speaker_id"]) for turn in truth_turns})
    cluster_map = optimal_cluster_map(predicted_speakers, truth_speakers, overlap_by_pair)

    boundaries = sorted(
        {
            int(turn[key])
            for turn in [*truth_turns, *predicted_turns]
            for key in ("start_ms", "end_ms")
        }
    )
    missed_ms = 0
    false_alarm_ms = 0
    confusion_ms = 0
    detected_truth_ms = 0
    speaker_intersection_ms = {speaker: 0 for speaker in truth_speakers}
    speaker_union_ms = {speaker: 0 for speaker in truth_speakers}
    inverse_map = {truth: predicted for predicted, truth in cluster_map.items()}
    for start, end in zip(boundaries, boundaries[1:]):
        duration = end - start
        if duration <= 0:
            continue
        truth_active = {
            str(turn["speaker_id"])
            for turn in truth_turns
            if int(turn["start_ms"]) < end and int(turn["end_ms"]) > start
        }
        predicted_active = {
            str(turn.get("speaker_id", "UNKNOWN"))
            for turn in predicted_turns
            if int(turn["start_ms"]) < end and int(turn["end_ms"]) > start
        }
        matched = sum(
            1
            for predicted in predicted_active
            if cluster_map.get(predicted) in truth_active
        )
        reference_count = len(truth_active)
        predicted_count = len(predicted_active)
        detected_truth_ms += min(reference_count, predicted_count) * duration
        missed_ms += max(0, reference_count - predicted_count) * duration
        false_alarm_ms += max(0, predicted_count - reference_count) * duration
        confusion_ms += max(0, min(reference_count, predicted_count) - matched) * duration
        for truth_speaker in truth_speakers:
            reference_present = truth_speaker in truth_active
            predicted_present = inverse_map.get(truth_speaker) in predicted_active
            if reference_present and predicted_present:
                speaker_intersection_ms[truth_speaker] += duration
            if reference_present or predicted_present:
                speaker_union_ms[truth_speaker] += duration

    coverage = detected_truth_ms / total_truth_ms
    missed_rate = missed_ms / total_truth_ms
    confusion_rate = confusion_ms / total_truth_ms
    false_alarm_rate = false_alarm_ms / total_truth_ms
    der = missed_rate + confusion_rate + false_alarm_rate
    speaker_jaccard_errors = {
        speaker: 1.0
        - speaker_intersection_ms[speaker] / max(1, speaker_union_ms[speaker])
        for speaker in truth_speakers
    }
    jer = sum(speaker_jaccard_errors.values()) / max(1, len(speaker_jaccard_errors))

    return {
        "speaker_count": len(predicted_speakers),
        "turn_count": len(predicted_turns),
        "coverage": round(coverage, 3),
        "missed_speech_rate": round(missed_rate, 3),
        "confusion_rate": round(confusion_rate, 3),
        "false_alarm_rate": round(false_alarm_rate, 3),
        "der": round(der, 3),
        "jaccard_error_rate": round(jer, 3),
        "speaker_jaccard_errors": {
            speaker: round(value, 3) for speaker, value in speaker_jaccard_errors.items()
        },
        "cluster_map": cluster_map,
        "speaker_mapping_method": "optimal_speaker_mapping_v2",
        "sample_turns": predicted_turns[:8],
    }


def run_owned_speaker(
    model_id: str, audio_path: Path, env: dict[str, str]
) -> dict[str, Any]:
    client = None
    started = time.monotonic()
    try:
        repo = Path(__file__).resolve().parents[1]
        resources = repo / "src-tauri/resources/python"
        sys.path.insert(0, str(resources))
        import importlib
        pyannote = model_id in ("pyannote-community-1", "pyannote-3-1", "reverb-diarization-v2", "whisper-diarization")
        module = "vox_jot_pyannote" if pyannote else "vox_jot_mlx_diarization"
        DiarizationClient = importlib.import_module(module + ".client").DiarizationClient
        from array import array

        app_data = default_model_root().parent.parent
        profile_adapter = "vox_jot_pyannote" if pyannote else "vox_jot_mlx"
        stt_protocol = json.loads((resources / profile_adapter / "protocol.json").read_text())
        python = (
            app_data
            / ("pyannote-runtime" if pyannote else "mlx-stt-runtime")
            / stt_protocol["adapter_version"]
            / "environment/bin/python"
        )
        expected_core = json.loads((repo / "speech-runtime/protocol.json").read_text())
        parent = app_data / "models/tts/runtime/macos-aarch64"
        roots = [parent, *parent.iterdir()] if parent.is_dir() else []
        diagnostic_core = env.get("VOX_JOT_DIAGNOSTIC_CORE_ROOT")
        if diagnostic_core:
            roots.insert(0, Path(diagnostic_core))
        core = next(
            (
                path
                for path in roots
                if (path / "protocol.json").is_file()
                and json.loads((path / "protocol.json").read_text()) == expected_core
            ),
            None,
        )
        if core is None or not python.is_file():
            return {
                "model_id": model_id,
                "status": "blocked",
                "error": "Prepare the managed speaker runtime through Vox Jot Model Hub before this diagnostic.",
            }
        import hashlib
        receipt = json.loads((python.parent.parent / "prepared.json").read_text())
        if (Path(receipt["core_root"]).resolve() != core.resolve()
            or receipt["adapter_version"] != stt_protocol["adapter_version"]
            or receipt["core_version"] != expected_core["adapter_version"]
            or receipt["requirements_sha256"] != hashlib.sha256((resources / profile_adapter / "requirements.txt").read_bytes()).hexdigest()):
            raise ValueError("The prepared speaker environment receipt does not match.")
        with wave.open(str(audio_path)) as audio:
            if (audio.getnchannels(), audio.getsampwidth(), audio.getframerate()) != (
                1,
                2,
                16000,
            ):
                raise ValueError("The fixture requires mono 16 kHz PCM16 audio.")
            integers = array("h", audio.readframes(audio.getnframes()))
            if sys.byteorder != "little": integers.byteswap()
            floats = array("f", (sample / 32768.0 for sample in integers))
            if sys.byteorder != "little": floats.byteswap()
            pcm = floats.tobytes()
        client = DiarizationClient(
            python, resources / module, core, expected_core
        )
        source = Path(env["VOX_JOT_SPEECH_ANALYSIS_MODEL_ROOT"]) / model_id
        backend = model_id
        if model_id == "whisper-diarization":
            component = json.loads((resources/"vox_jot_whisperx/protocol.json").read_text())["models"][0]["speaker"]
            backend = component["model_id"]
            source = source / component["folder"]
        client.prepare(source, backend)
        result = client.diarize(pcm)
        for turn in result["speaker_turns"]: turn["source_model_id"] = model_id
        return {
            "model_id": model_id,
            "status": "tested",
            "elapsed_ms": round((time.monotonic() - started) * 1000),
            "device": client.execution_device or "mlx",
            "speaker_turns": result["speaker_turns"],
            "returncode": 0,
        }
    except Exception as exc:
        return {"model_id": model_id, "status": "blocked", "error": str(exc)}
    finally:
        if client is not None:
            client.close()


def run_model(model_id: str, audio_path: Path, env: dict[str, str]) -> dict[str, Any]:
    if model_id not in DEFAULT_MODELS:
        return {"model_id": model_id, "status": "blocked", "error": "Unknown canonical speaker model."}
    if model_id != "onnx-polyvoice-diarization":
        return run_owned_speaker(model_id, audio_path, env)
    started = time.monotonic()
    try:
        from native_speaker_diagnostic import run_polyvoice
        payload = run_polyvoice(audio_path)
        return {
            "model_id": model_id, "status": "tested", "device": payload["device"],
            "elapsed_ms": payload["elapsed_ms"][0],
            "launch_elapsed_ms": round((time.monotonic() - started) * 1000),
            "owner": payload["adapter"], "adapter_version": payload["adapter_version"],
            "source_diagnostic": True, "speaker_turns": payload["speaker_turns"], "returncode": 0,
        }
    except Exception as exc:
        return {"model_id": model_id, "status": "blocked", "error": str(exc)}


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--truth",
        default="output/speaker-isolation-eval/librispeech-4speaker-turns.truth.json",
    )
    parser.add_argument(
        "--audio",
        default="output/speaker-isolation-eval/librispeech-4speaker-turns.wav",
    )
    parser.add_argument(
        "--output",
        default="output/speaker-isolation-eval/results-latest.json",
    )
    parser.add_argument("--model", action="append", dest="models")
    parser.add_argument("--diagnostic-core-root", type=Path)
    return parser.parse_args()


def main() -> int:
    args = parse_args()
    truth_path = Path(args.truth)
    audio_path = Path(args.audio)
    output_path = Path(args.output)

    truth = json.loads(truth_path.read_text(encoding="utf-8"))
    truth_turns = truth["turns"]

    env = os.environ.copy()
    if args.diagnostic_core_root:
        env["VOX_JOT_DIAGNOSTIC_CORE_ROOT"] = str(args.diagnostic_core_root.resolve())
    env.setdefault("VOX_JOT_SPEECH_ANALYSIS_MODEL_ROOT", str(default_model_root()))

    results: list[dict[str, Any]] = []
    for model_id in args.models or DEFAULT_MODELS:
        print(f"Running {model_id}...", file=sys.stderr)
        result = run_model(model_id, audio_path, env)
        if result["status"] == "tested":
            speaker_turns = result.pop("speaker_turns")
            result.update(score_turns(speaker_turns, truth_turns))
        results.append(result)

    payload = {
        "generated_at": datetime.now(timezone.utc).isoformat().replace("+00:00", "Z"),
        "methodology_version": "2.0.0",
        "evidence_tier": "diagnostic",
        "ranking_eligible": False,
        "diagnostic_core_override": env.get("VOX_JOT_DIAGNOSTIC_CORE_ROOT"),
        "ranking_blocker": (
            "The current single four-speaker fixture lacks the required two-speaker, "
            "overlap, noise, and far-field v2 domains."
        ),
        "truth": truth,
        "results": results,
    }
    output_path.parent.mkdir(parents=True, exist_ok=True)
    output_path.write_text(json.dumps(payload, indent=2), encoding="utf-8")
    print(f"Wrote speaker-isolation report to {output_path}")
    return 0 if all(result["status"] == "tested" for result in results) else 1


if __name__ == "__main__":
    raise SystemExit(main())
