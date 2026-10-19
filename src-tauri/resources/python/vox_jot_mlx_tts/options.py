"""Explicit generation inputs shared by native and diagnostic callers."""

from dataclasses import dataclass, fields
import math


@dataclass(frozen=True)
class GenerationOptions:
    model: str
    text: str
    voice: str | None = None
    instruct: str | None = None
    lang_code: str = "en"
    speed: float = 1.0
    temperature: float = 0.7
    repetition_penalty: float = 1.0
    top_p: float | None = None
    top_k: int | None = None
    min_p: float | None = None
    cfg_weight: float | None = None
    exaggeration: float | None = None
    ref_audio: str | None = None
    ref_text: str | None = None
    max_tokens: int = 1200

    @classmethod
    def from_request(cls, source, body):
        if not isinstance(body, dict):
            raise ValueError("Generation options must be an object.")
        allowed = {field.name for field in fields(cls)} - {"model"}
        unknown = set(body) - allowed
        if unknown:
            raise ValueError(
                "Unsupported generation options: " + ", ".join(sorted(unknown))
            )
        for key, value in body.items():
            if value is None:
                if key in {
                    "text",
                    "lang_code",
                    "speed",
                    "temperature",
                    "repetition_penalty",
                    "max_tokens",
                }:
                    raise ValueError("Required generation options cannot be null.")
                continue
            if key in {
                "text",
                "voice",
                "instruct",
                "lang_code",
                "ref_audio",
                "ref_text",
            }:
                if not isinstance(value, str) or len(value.encode()) > 65536:
                    raise ValueError("Invalid text or voice option.")
            elif (
                isinstance(value, bool)
                or not isinstance(value, (int, float))
                or not math.isfinite(value)
            ):
                raise ValueError("Generation controls must be finite numbers.")
        options = cls(model=source, **body)
        if not isinstance(options.max_tokens, int) or (
            options.top_k is not None and not isinstance(options.top_k, int)
        ):
            raise ValueError("Token limits and top-k must be integers.")
        if (
            not isinstance(options.text, str)
            or not options.text.strip()
            or not 16 <= options.max_tokens <= 4096
        ):
            raise ValueError("Text and a bounded token limit are required.")
        if (
            not 0.5 <= options.speed <= 2
            or not 0 <= options.temperature <= 2
            or options.repetition_penalty < 1
        ):
            raise ValueError("Generation controls are outside their supported range.")
        for value in [options.top_p, options.min_p]:
            if value is not None and not 0 <= value <= 1:
                raise ValueError("Sampling probability is outside its supported range.")
        for value, maximum in [
            (options.cfg_weight, 5),
            (options.exaggeration, 2),
            (options.top_k, 500),
        ]:
            if value is not None and not 0 <= value <= maximum:
                raise ValueError(
                    "Generation controls are outside their supported range."
                )
        return options
