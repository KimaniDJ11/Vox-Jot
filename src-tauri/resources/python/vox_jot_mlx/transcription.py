"""Warm MLX inference preserves provider text and optional real timestamps."""

import inspect
import math


def value(item, name, default=None):
    return (
        item.get(name, default)
        if isinstance(item, dict)
        else getattr(item, name, default)
    )


def plain_text(text):
    if not isinstance(text, str):
        raise RuntimeError("The MLX provider did not return transcript text.")
    text = text.strip()
    for marker in ("<|channel|>final", "<|channel|>analysis", "<|channel|>thought"):
        if marker in text:
            text = text.split(marker)[-1].strip()
    return text.replace("\n", " ").strip()


def timed_segments(result):
    for name in ("segments", "sentences"):
        segments = []
        for segment in value(result, name, []) or []:
            start = value(segment, "start", value(segment, "start_time"))
            end = value(segment, "end", value(segment, "end_time"))
            # Confidence-only provider entries are not timestamp evidence.
            if start is None or end is None:
                continue
            start, end = float(start), float(end)
            if not math.isfinite(start) or not math.isfinite(end):
                raise RuntimeError("The MLX provider returned invalid timestamps.")
            text = plain_text(value(segment, "text", ""))
            if text:
                start_ms = max(0, round(start * 1000))
                segments.append(
                    {
                        "start_ms": start_ms,
                        "end_ms": max(start_ms, round(end * 1000)),
                        "text": text,
                    }
                )
        if segments:
            return segments
    return []


def transcript_text(result, text, structured):
    if not structured:
        return text
    # The prepared VibeVoice graph already validated the whole frame once.
    return " ".join(part for segment in value(result, "segments", [])
                    if (part := plain_text(value(segment, "text", ""))))


class MlxModel:
    def __init__(self, model, *, structured_transcript=False):
        self.model = model
        self.structured_transcript = structured_transcript
        generate = getattr(model, "generate", None)
        # Test transport doubles and batch-only models cannot imply streaming.
        self.parameters = (
            inspect.signature(generate).parameters if callable(generate) else {}
        )

    def transcribe(self, audio, text_policy, collect_segments):
        import mlx.core as mx

        kwargs = {}
        # VibeVoice expects 24 kHz without this declared input rate. All other
        # pinned STT providers consume the app's native 16 kHz waveform.
        if "sampling_rate" in self.parameters:
            kwargs["sampling_rate"] = 16000
        result = self.model.generate(mx.array(audio), **kwargs)
        if inspect.isgenerator(result):
            parts = [
                chunk if isinstance(chunk, str) else value(chunk, "text", "")
                for chunk in result
            ]
            result = {"text": "".join(parts)}
        text = result if isinstance(result, str) else value(result, "text")
        if not isinstance(text, str):
            raise RuntimeError("The MLX provider did not return a transcript.")
        # Plain text is one contract for both consumers. Ordinary provider text
        # is preserved verbatim; dictation never walks or converts timestamps.
        text = transcript_text(result, text, self.structured_transcript)
        segments = timed_segments(result) if collect_segments else []
        if text_policy == "provider_text":
            text = plain_text(text)
        return {"text": text.strip(), "segments": segments}
