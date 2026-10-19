"""Vox Jot's complete-frame parser for the pinned VibeVoice ASR graph.

The graph calls this once after generation. Replacing its permissive prefix
parser avoids decoding JSON again in the dictation/file output formatter.
"""

import json

from vox_jot_owned_pcm import TranscriptBlocked


class VibeVoiceTranscript:
    def parse_transcription(self, text):
        frame = text.strip()
        for prefix in ("```json\n", "```\n"):
            if frame.startswith(prefix) and frame.endswith("\n```"):
                frame = frame[len(prefix):-len("\n```")]
                break
        try:
            entries = json.loads(frame)
            if isinstance(entries, dict):
                entries = [entries]
            if not isinstance(entries, list) or any(
                not isinstance(entry, dict) or not isinstance(entry.get("Content"), str)
                for entry in entries
            ):
                raise ValueError("Invalid structured transcript entries")
        except (ValueError, TypeError) as error:
            raise TranscriptBlocked(
                "MLX returned an incomplete structured transcript; no partial text was returned."
            ) from error
        mapping = {"Start time": "start", "Start": "start", "End time": "end",
                   "End": "end", "Speaker ID": "speaker_id", "Speaker": "speaker_id",
                   "Content": "text"}
        return [{new: entry[old] for old, new in mapping.items() if old in entry} for entry in entries]
