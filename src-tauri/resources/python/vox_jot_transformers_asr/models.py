"""Native, local-only Transformers algorithms behind the owned PCM boundary."""

import gc
import json
from pathlib import Path
import sys

from vox_jot_torch_guards import import_guarded_torch
from vox_jot_transcription_text import normalize_text
from vox_jot_owned_pcm import TranscriptBlocked
from . import MODELS

GRANITE_PROMPT = (
    "<|audio|>Transcribe the speech verbatim with proper punctuation and capitalization. "
    "Preserve the product name Vox Jot exactly. If the speaker says one, two, three, four, "
    "or five, write those words instead of digits."
)


def validate_source(model_id, source):
    directory = Path(source)
    if model_id not in MODELS or not directory.is_absolute():
        raise ValueError("Install a canonical Transformers ASR model through Model Hub.")
    required = MODELS[model_id]["required_files"]
    if not all((directory / name).is_file() for name in required):
        raise ValueError("The canonical ASR model snapshot is incomplete.")
    config = json.loads((directory / "config.json").read_text())
    if config.get("model_type") != MODELS[model_id]["model_type"]:
        raise ValueError("The model does not match the canonical ASR selection.")
    single = directory / "model.safetensors"
    index = directory / "model.safetensors.index.json"
    if not single.is_file():
        if not index.is_file():
            raise ValueError("The canonical ASR safetensors are missing.")
        files = set(json.loads(index.read_text()).get("weight_map", {}).values())
        if not files or any(
            not isinstance(name, str)
            or Path(name).name != name
            or not name.endswith(".safetensors")
            or not (directory / name).is_file()
            for name in files
        ):
            raise ValueError("The canonical ASR model shards are incomplete.")
    return directory


def device_name(torch):
    if torch.cuda.is_available():
        return "cuda"
    if sys.platform == "darwin" and torch.backends.mps.is_available():
        return "mps"
    return "cpu"


class NativeAsr:
    def __init__(self, model_id, processor, model, torch, device):
        self.model_id, self.processor, self.model = model_id, processor, model
        self.torch, self.device = torch, device
        self.prompt = (
            processor.tokenizer.apply_chat_template(
                [{"role": "user", "content": GRANITE_PROMPT}],
                tokenize=False,
                add_generation_prompt=True,
            )
            if model_id == "granite-speech-4-1-2b"
            else None
        )

    def transcribe(self, audio, text_policy):
        # Keep provider generation limits, prompts, dtype and full chunk-index
        # reassembly. No temporary file, pipeline patch or model load occurs.
        with self.torch.inference_mode():
            if self.model_id == "granite-speech-4-1-2b":
                wav = self.torch.tensor(audio, dtype=self.torch.float32).unsqueeze(0)
                inputs = self.processor(
                    self.prompt, wav, device=self.device, return_tensors="pt"
                ).to(self.device)
                outputs = self.model.generate(
                    **inputs, max_new_tokens=512, do_sample=False, num_beams=1
                )
                offset = inputs["input_ids"].shape[-1]
                decoded = self.processor.tokenizer.batch_decode(
                    self.completed_tokens(outputs, 512, offset),
                    add_special_tokens=False,
                    skip_special_tokens=True,
                )[0]
            else:
                inputs = self.processor(
                    audio, language="en", punctuation=True,
                    sampling_rate=16000, return_tensors="pt"
                )
                audio_chunk_index = inputs.pop("audio_chunk_index", None)
                inputs.to(self.model.device, dtype=self.model.dtype)
                outputs = self.model.generate(**inputs, max_new_tokens=256)
                decoded = self.processor.decode(
                    self.completed_tokens(outputs, 256),
                    skip_special_tokens=True,
                    audio_chunk_index=audio_chunk_index,
                    language="en",
                )
                if isinstance(decoded, list):
                    decoded = decoded[0] if decoded else ""
        return normalize_text(decoded)

    def completed_tokens(self, outputs, limit, prefix=0):
        # Decode already needs these host token IDs. Transfer them once and
        # reject cap-limited output without adding another GPU synchronization.
        rows = outputs.tolist()
        if prefix:
            rows = [rows[0][prefix:]]
        eos = getattr(getattr(self.model, "generation_config", None), "eos_token_id", None)
        eos = eos if isinstance(eos, (list, tuple)) else [eos]
        if any(len(row) >= limit and not any(token in eos for token in row) for row in rows):
            raise TranscriptBlocked("ASR reached its generation limit; no complete transcript was returned.")
        return rows


def load_model(key, *, device=None):
    model_id, source = json.loads(key)
    directory = validate_source(model_id, source)
    torch = import_guarded_torch()
    from transformers import AutoModelForSpeechSeq2Seq, AutoProcessor

    device = device if device is not None else device_name(torch)
    processor = AutoProcessor.from_pretrained(
        directory, local_files_only=True, trust_remote_code=False
    )
    model = AutoModelForSpeechSeq2Seq.from_pretrained(
        directory,
        dtype=torch.float32,
        local_files_only=True,
        trust_remote_code=False,
        use_safetensors=True,
    ).to(device).eval()
    if model_id == "granite-speech-4-1-2b":
        from .projector import own_granite_projector
        model = own_granite_projector(model)
    return NativeAsr(model_id, processor, model, torch, device)


def dispose_model():
    gc.collect()
    torch = import_guarded_torch()
    if torch.cuda.is_available():
        torch.cuda.empty_cache()
    if sys.platform == "darwin" and torch.backends.mps.is_available():
        torch.mps.empty_cache()
