"""Owned VibeVoice algorithm; immutable app inputs, local tokenizer, warm graph.

No repository checkout, runtime code repair, implicit Hub access or inference-time
voice loads. The native-generated manifest owns all package and preset inputs.
"""
from __future__ import annotations

import copy
from collections import OrderedDict
from functools import lru_cache
import json
import math
from pathlib import Path
import wave
import io


@lru_cache(maxsize=1)
def resource_profile() -> dict:
    manifest = json.loads(Path(__file__).with_name("models.generated.json").read_text())
    profile = manifest["resource_profiles"]["vibevoice"]
    if profile.get("schema_version") != 1 or not profile.get("voices"):
        raise ValueError("The bundled VibeVoice resource profile is invalid.")
    return profile


def import_probe() -> str:
    profile = resource_profile()
    expected = dict(requirement.split("==", 1) for requirement in profile["requirements"])
    return f"""import importlib.metadata as metadata, json
expected = {expected!r}
assert all(metadata.version(name) == version for name, version in expected.items())
from vibevoice.modular.modeling_vibevoice_streaming_inference import VibeVoiceStreamingForConditionalGenerationInference
from vibevoice.processor.vibevoice_streaming_processor import VibeVoiceStreamingProcessor
source = json.loads(metadata.distribution('vibevoice').read_text('direct_url.json'))
assert source['url'] == {profile['source']['url']!r}
assert source['archive_info']['hashes']['sha256'] == {profile['source']['sha256']!r}
"""


def voice_entries(root: Path) -> list[dict]:
    result = []
    for voice in resource_profile()["voices"]:
        path = root / voice["relative"]
        if path.is_symlink() or not path.is_file() or path.stat().st_size == 0:
            raise ValueError("A VibeVoice preset voice is missing. Reinstall this model in Model Hub.")
        result.append({"id": voice["id"], "name": voice["label"], "label": voice["label"], "locale": voice["locale"]})
    return result


def selected_voice(voice: str | None) -> str:
    requested = voice or resource_profile()["default_voice"]
    if not isinstance(requested, str) or requested not in {v["id"] for v in resource_profile()["voices"]}:
        raise ValueError("Select an available VibeVoice preset voice.")
    return requested


def local_processor(root: Path):
    from vibevoice.modular.modular_vibevoice_text_tokenizer import VibeVoiceTextTokenizerFast
    from vibevoice.processor.vibevoice_streaming_processor import VibeVoiceStreamingProcessor
    from vibevoice.processor.vibevoice_tokenizer_processor import VibeVoiceTokenizerProcessor

    # Upstream's convenience constructor resolves the config's remote Qwen ID.
    # Construct its same documented components from the installed local sidecar.
    config = json.loads((root / "preprocessor_config.json").read_text())
    audio = config.get("audio_processor", {})
    tokenizer = VibeVoiceTextTokenizerFast.from_pretrained(str(root / "qwen-tokenizer"), local_files_only=True)
    audio_processor = VibeVoiceTokenizerProcessor(
        sampling_rate=audio.get("sampling_rate", 24000),
        normalize_audio=audio.get("normalize_audio", True),
        target_dB_FS=audio.get("target_dB_FS", -25),
        eps=audio.get("eps", 1e-6),
    )
    return VibeVoiceStreamingProcessor(
        tokenizer=tokenizer, audio_processor=audio_processor,
        speech_tok_compress_ratio=config.get("speech_tok_compress_ratio", 3200),
        db_normalize=config.get("db_normalize", True),
    )


def _tensor_output(last_hidden_state, past_key_values, hidden_states, attentions):
    # Torch's restricted loader rejects SETITEMS on ModelOutput subclasses.
    # Decode that exact upstream container as a plain OrderedDict, then build
    # a new typed output after restricted deserialization. No unrestricted
    # pickle loader or process-global monkey patch is needed.
    return OrderedDict((k, v) for k, v in zip(
        ("last_hidden_state", "past_key_values", "hidden_states", "attentions"),
        (last_hidden_state, past_key_values, hidden_states, attentions),
    ) if v is not None)


def load_prompt(torch, path: Path, device):
    from transformers.cache_utils import DynamicCache
    from transformers.modeling_outputs import BaseModelOutputWithPast
    with torch.serialization.safe_globals([
        DynamicCache,
        (_tensor_output, "transformers.modeling_outputs.BaseModelOutputWithPast"),
    ]):
        prompt = torch.load(str(path), map_location=device, weights_only=True)
    if not isinstance(prompt, dict) or set(prompt) != {"lm", "tts_lm", "neg_lm", "neg_tts_lm"}:
        raise ValueError("The VibeVoice preset prompt is invalid.")
    return {key: BaseModelOutputWithPast(**value) for key, value in prompt.items()}


def execution_device(torch):
    if torch.backends.mps.is_available():
        return "mps", torch.float32, "sdpa"
    if torch.cuda.is_available():
        return "cuda", torch.bfloat16, "flash_attention_2"
    return "cpu", torch.float32, "sdpa"


class VibeVoiceEngine:
    def __init__(self, root: Path):
        import torch
        from vibevoice.modular.modeling_vibevoice_streaming_inference import VibeVoiceStreamingForConditionalGenerationInference

        self.torch = torch
        self.device, dtype, attention = execution_device(torch)
        kwargs = {"torch_dtype": dtype, "attn_implementation": attention, "local_files_only": True}
        if self.device != "mps":
            kwargs["device_map"] = self.device
        try:
            model = VibeVoiceStreamingForConditionalGenerationInference.from_pretrained(str(root), **kwargs)
        except Exception:
            if self.device != "cuda":
                raise
            kwargs["attn_implementation"] = "sdpa"
            model = VibeVoiceStreamingForConditionalGenerationInference.from_pretrained(str(root), **kwargs)
        if self.device == "mps":
            model = model.to(self.device)
        model.eval()
        model.set_ddpm_inference_steps(num_steps=5)
        processor = local_processor(root)
        voice_entries(root)
        # Preset files come from the immutable Git object recipe and contain
        # only tensor containers. Never enable arbitrary pickle execution.
        prompts = {voice["id"]: load_prompt(torch, root / voice["relative"], self.device) for voice in resource_profile()["voices"]}
        self.model, self.processor, self.prompts = model, processor, prompts

    def synthesize(self, payload: dict, output: Path):
        voice = selected_voice(payload.get("voice"))
        cfg = float(payload.get("controls", {}).get("cfg_weight", 1.3))
        if not math.isfinite(cfg):
            raise ValueError("VibeVoice guidance must be finite.")
        prompt = self.prompts[voice]
        inputs = self.processor.process_input_with_cached_prompt(
            text=payload["text"], cached_prompt=prompt, padding=True,
            return_tensors="pt", return_attention_mask=True,
        )
        with self.torch.no_grad():
            result = self.model.generate(
                **inputs, max_new_tokens=None, cfg_scale=max(0.0, min(5.0, cfg)),
                tokenizer=self.processor.tokenizer, generation_config={"do_sample": False},
                verbose=False, all_prefilled_outputs=copy.deepcopy(prompt) if prompt is not None else None,
            )
        self.processor.save_audio(result.speech_outputs[0], output_path=str(output))


def validate_audio(data: bytes):
    if len(data) < 12 or not data.startswith(b"RIFF") or int.from_bytes(data[4:8], "little") + 8 != len(data):
        raise RuntimeError("VibeVoice returned incomplete RIFF audio.")
    with wave.open(io.BytesIO(data), "rb") as audio:
        frames = audio.getnframes()
        if frames == 0 or audio.getframerate() != 24000 or audio.getsampwidth() != 2 or audio.getnchannels() not in (1, 2):
            raise RuntimeError("VibeVoice returned empty or unsupported audio.")
        if len(audio.readframes(frames)) != frames * audio.getnchannels() * 2:
            raise RuntimeError("VibeVoice returned incomplete audio frames.")
