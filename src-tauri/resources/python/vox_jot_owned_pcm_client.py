"""File-ASR diagnostics share the product's negotiated warm Speech worker."""

import argparse
import json
from pathlib import Path
import sys
import time
from urllib.parse import urlencode
from uuid import uuid4
import wave

from vox_jot_owned_client import OwnedClient


class PcmClient(OwnedClient):
    def __init__(self, python, adapter, core, expected_core, module):
        super().__init__(python, adapter, core, expected_core, module)
        self.source, self.backend, self.lease_id = None, None, None

    def prepare(self, source, backend):
        source = str(source)
        if (self.source, self.backend) == (
            source,
            backend,
        ) and self.process.poll() is None:
            return
        try:
            if self.lease_id:
                state = json.loads(
                    self.call(
                        "runtime/models",
                        {
                            "action": "release",
                            "lease_id": self.lease_id,
                            "unload": True,
                        },
                        timeout=5,
                    )
                )
                if (
                    state.get("lease_id") != self.lease_id
                    or state.get("released") is not True
                ):
                    raise RuntimeError("Speech model release was not confirmed.")
            lease = str(uuid4())
            state = json.loads(
                self.call(
                    "runtime/models",
                    {
                        "action": "acquire",
                        "model": source,
                        "backend": backend,
                        "lease_id": lease,
                    },
                )
            )
            if (
                state.get("ready") is not True
                or state.get("leases", 0) == 0
                or state.get("lease_id") != lease
            ):
                raise RuntimeError("Speech model preparation was not confirmed.")
            self.source, self.backend, self.lease_id = source, backend, lease
        except BaseException:
            self.close()
            raise

    def transcribe(
        self, pcm, timeout=300, text_policy="dictation", collect_segments=False
    ):
        return self.execute_pcm(
            "v1/audio/transcriptions/pcm",
            pcm,
            timeout,
            "text",
            {
                "text_policy": text_policy,
                **({"collect_segments": "true"} if collect_segments else {}),
            },
        )

    def execute_pcm(self, endpoint, pcm, timeout, field, options):
        if not self.lease_id:
            raise RuntimeError("Prepare Speech before transcription.")
        try:
            path = (
                endpoint
                + "?"
                + urlencode(
                    {
                        "model": self.source,
                        "backend": self.backend,
                        "lease_id": self.lease_id,
                        "sample_rate": 16000,
                        **options,
                    }
                )
            )
            result = json.loads(
                self.call_raw(path, pcm, "application/octet-stream", timeout)
            )
            if result.get("lease_id") != self.lease_id or not isinstance(
                result.get(field), {"text": str, "speaker_turns": list, "emotion": dict}[field]
            ):
                raise RuntimeError("Speech returned an unconfirmed transcription.")
            return result
        except BaseException:
            self.close()
            raise


def run(client_type, adapter, *, backends=("mlx-vlm", "transformers", "mlx")):
    parser = argparse.ArgumentParser()
    parser.add_argument("--core", required=True)
    parser.add_argument("--model", required=True)
    parser.add_argument(
        "--backend", choices=backends, required=True
    )
    parser.add_argument("--audio", nargs="+", required=True)
    parser.add_argument(
        "--text-policy", choices=["dictation", "provider_text"], default="provider_text"
    )
    args = parser.parse_args()
    import numpy as np

    core_protocol = Path(__file__).resolve().parents[3] / "speech-runtime/protocol.json"
    client = client_type(
        sys.executable,
        adapter,
        args.core,
        json.loads(core_protocol.read_text()),
    )
    results = []
    try:
        start = time.perf_counter()
        client.prepare(args.model, args.backend)
        preparation_ms = (time.perf_counter() - start) * 1000
        for path in args.audio:
            with wave.open(path) as audio:
                if (
                    audio.getnchannels(),
                    audio.getsampwidth(),
                    audio.getframerate(),
                ) != (1, 2, 16000):
                    raise ValueError(
                        "The diagnostic requires decoded 16 kHz mono PCM16 WAV."
                    )
                pcm = (
                    np.frombuffer(
                        audio.readframes(audio.getnframes()), dtype="<i2"
                    ).astype("<f4")
                    / 32768
                ).tobytes()
            start = time.perf_counter()
            result = client.transcribe(
                pcm,
                text_policy=args.text_policy,
                collect_segments="timed-transcription"
                in client.protocol["capabilities"],
            )
            results.append(
                {
                    "ok": True,
                    "text": result["text"],
                    "latency_ms": (time.perf_counter() - start) * 1000,
                    "segments": result.get("segments", []),
                    "speaker_turns": [],
                    "device": client.execution_device or args.backend,
                }
            )
        print(
            json.dumps(
                {"ok": True, "preparation_ms": preparation_ms, "samples": results}
            )
        )
    finally:
        client.close()
