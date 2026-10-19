"""Preserved provider-text normalization shared by file speech adapters."""

from typing import Any


def normalize_text(value: Any) -> str:
    if value is None:
        return ""
    if isinstance(value, dict):
        for key in ("text", "content", "answer", "response"):
            if key in value:
                return normalize_text(value[key])
        return " ".join(normalize_text(item) for item in value.values()).strip()
    if isinstance(value, list):
        return " ".join(normalize_text(item) for item in value).strip()
    text = str(value).strip()
    for marker in ("<|channel|>final", "<|channel|>analysis", "<|channel|>thought"):
        if marker in text:
            text = text.split(marker)[-1].strip()
    return text.replace("\n", " ").strip()
