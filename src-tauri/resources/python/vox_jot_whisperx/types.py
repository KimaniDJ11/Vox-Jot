# Derived from WhisperX 3.4.2, Copyright (c) 2024 Max Bain.
# BSD-2-Clause; see LICENSE.whisperx and README.md for scoped changes.
from typing import TypedDict, List


class SingleSegment(TypedDict):
    """
    A single segment (up to multiple sentences) of a speech.
    """

    start: float
    end: float
    text: str


class TranscriptionResult(TypedDict):
    """
    A list of segments and word segments of a speech.
    """
    segments: List[SingleSegment]
    language: str


from dataclasses import dataclass

@dataclass
class Segment:
    start: float
    end: float
    speaker: str
