"""Local, prepared processors preserve Gemma's greedy audio ASR algorithm."""

from __future__ import annotations

import json
from pathlib import Path

ASR_PROMPT = (
    "Transcribe the following speech segment in its original language. "
    "Only output the transcription, with no newlines. "
    "When transcribing numbers, write digits where appropriate."
)


def normalize_text(value):
    if value is None:
        return ""
    if isinstance(value, dict):
        for key in ("text", "content", "answer", "response"):
            if key in value:
                return normalize_text(value[key])
        return " ".join(normalize_text(v) for v in value.values()).strip()
    if isinstance(value, list):
        return " ".join(normalize_text(item) for item in value).strip()
    text = str(value).strip()
    for marker in ("<|channel|>final", "<|channel|>analysis", "<|channel|>thought"):
        if marker in text:
            text = text.split(marker)[-1].strip()
    return text.replace("\n", " ").strip()


def local_snapshot(source):
    path = Path(source)
    if not path.is_absolute() or not path.is_dir():
        raise ValueError("Install a local Gemma snapshot through Model Hub.")
    for name in ("config.json", "processor_config.json", "tokenizer_config.json"):
        config = json.loads((path / name).read_text())
        if config.get("auto_map"):
            raise ValueError("Gemma audio does not execute checkpoint Python code.")
        if name == "config.json" and config.get("model_type") != "gemma4":
            raise ValueError("This adapter requires a Gemma 4 checkpoint.")
    if not (path / "tokenizer.json").is_file() or not any(path.glob("*.safetensors")):
        raise ValueError("The local Gemma snapshot is incomplete.")
    return path


class TransformersTranscriber:
    def __init__(self, source):
        import torch
        from transformers import Gemma4ForConditionalGeneration
        from transformers.models.gemma4.processing_gemma4 import Gemma4Processor

        self.torch = torch
        # The MLX package registers its processor globally. This worker can
        # switch backends, so Torch uses its exact native processor/model classes.
        self.processor = Gemma4Processor.from_pretrained(
            source, local_files_only=True, trust_remote_code=False
        )
        self.model = Gemma4ForConditionalGeneration.from_pretrained(
            source,
            dtype="auto",
            device_map="auto",
            local_files_only=True,
            trust_remote_code=False,
            use_safetensors=True,
        )
        # Template/tokenizer/config work belongs to preparation. Supplying the
        # already-decoded PCM avoids the previous temporary WAV and reread.
        self.prompt = self.processor.apply_chat_template(
            [
                {
                    "role": "user",
                    "content": [
                        {"type": "text", "text": ASR_PROMPT},
                        {"type": "audio"},
                    ],
                }
            ],
            tokenize=False,
            add_generation_prompt=True,
            enable_thinking=False,
        )

    def transcribe(self, audio):
        inputs = self.processor(
            text=[self.prompt], audio=[audio], sampling_rate=16000, return_tensors="pt"
        )
        target_device = getattr(self.model, "device", None)
        if target_device is not None:
            inputs = inputs.to(target_device)
        input_len = inputs["input_ids"].shape[-1]
        with self.torch.inference_mode():
            outputs = self.model.generate(**inputs, max_new_tokens=512, do_sample=False)
        response = self.processor.decode(
            outputs[0][input_len:], skip_special_tokens=False
        )
        parsed = self.processor.parse_response(response, prefix=self.prompt)
        return normalize_text(parsed if parsed else response)


class MlxTranscriber:
    def __init__(self, source):
        from mlx_vlm.generate import generate
        from mlx_vlm.prompt_utils import apply_chat_template
        from mlx_vlm.utils import load

        self.generate = generate
        self.model, self.processor = load(
            source, local_files_only=True, trust_remote_code=False
        )
        self.prompt = apply_chat_template(
            self.processor,
            self.model.config,
            ASR_PROMPT,
            num_audios=1,
            enable_thinking=False,
        )

    def transcribe(self, audio):
        inputs = self.processor(
            text=[self.prompt], audio=[(audio, 16000)], return_tensors="mlx"
        )
        options = {
            k: v for k, v in inputs.items() if k not in ("input_ids", "attention_mask")
        }
        result = self.generate(
            self.model,
            self.processor,
            self.prompt,
            input_ids=inputs["input_ids"],
            mask=inputs.get("attention_mask"),
            max_tokens=512,
            temperature=0.0,
            enable_thinking=False,
            verbose=False,
            **options,
        )
        return normalize_text(getattr(result, "text", result))


def load_model(key):
    backend, source = json.loads(key)
    source = local_snapshot(source)
    if backend == "mlx-vlm":
        return MlxTranscriber(source)
    if backend == "transformers":
        return TransformersTranscriber(source)
    raise ValueError("Unsupported Gemma audio backend.")


def dispose_model():
    import gc
    import sys

    gc.collect()
    if "mlx.core" in sys.modules:
        sys.modules["mlx.core"].clear_cache()
    if "torch" in sys.modules:
        torch = sys.modules["torch"]
        if torch.cuda.is_available():
            torch.cuda.empty_cache()
        if torch.backends.mps.is_available():
            torch.mps.empty_cache()
