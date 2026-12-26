"""Higgs STT inference only: local safetensors, Whisper frontend and Qwen3 decoder.

The encoder, projector, prompt and repetition algorithms derive from Boson AI's
Apache-2.0 checkpoint at 2ffd1aa39f5a1266931e405cba12e404a9f994b2.
Checkpoint Python, training/audio-output graphs and custom generation overrides
are never imported. The decoder uses the pinned Transformers generation owner.
"""

from __future__ import annotations

import json
from pathlib import Path
import re
from vox_jot_owned_pcm import TranscriptBlocked


def local_snapshot(source):
    path = Path(source)
    if not path.is_absolute() or not path.is_dir():
        raise ValueError("A local canonical Higgs snapshot is required.")
    config = json.loads((path / "config.json").read_text())
    required = {
        "model_type": "higgs_audio_3",
        "audio_adapter_type": "stack",
        "projector_type": "mlp",
        "projector_temporal_downsample": 2,
        "audio_num_codebooks": 1,
        "encode_whisper_embed": 1,
        "chunk_size_seconds": 4.0,
        "encoder_padding_method": "longest",
        "duplicate_audio_triplet": False,
        "split_vads": False,
    }
    if any(config.get(k) != v for k, v in required.items()):
        raise ValueError("Unsupported Higgs STT architecture.")
    if config.get("auto_map") not in (
        None,
        {
            "AutoConfig": "configuration_higgs_audio.HiggsAudio3Config",
            "AutoModel": "modeling_higgs_audio.HiggsAudio3Model",
        },
    ):
        raise ValueError("Unrecognized Higgs checkpoint code declaration.")
    if config.get("text_config", {}).get("model_type") != "qwen3":
        raise ValueError("Higgs requires its Qwen3 text decoder.")
    for name in (
        "tokenizer_config.json",
        "tokenizer.json",
        "generation_config.json",
        "model.safetensors.index.json",
    ):
        if not (path / name).is_file():
            raise ValueError("The Higgs snapshot is incomplete.")
    return path, config


def normalize_text(text):
    text = text.split("assistant\n")[-1]
    text = re.sub(r"<think>.*?</think>", "", text, flags=re.DOTALL)
    if "<think>" in text:
        raise TranscriptBlocked(
            "Higgs returned unfinished reasoning; no transcript was returned."
        )
    words = re.sub(r"<\|.*?\|>", "", text).strip().split()
    # Preserve the publisher's deterministic consecutive-word and phrase cap.
    for n in range(16, 0, -1):
        out, index = [], 0
        while index < len(words):
            if (
                len(out) >= n
                and index + n <= len(words)
                and words[index : index + n] == out[-n:]
            ):
                repeats = 1
                while (
                    len(out) >= n * (repeats + 1)
                    and out[-n * (repeats + 1) : len(out) - n * repeats] == out[-n:]
                ):
                    repeats += 1
                if repeats >= (3 if n == 1 else 2):
                    index += n
                    continue
            out.append(words[index])
            index += 1
        words = out
    return " ".join(words)


def audio_features(frontend, audio):
    import numpy as np

    # Canonical STT config uses four-second encoder chunks, not separate ASR runs.
    chunks = [audio[start : start + 64000] for start in range(0, len(audio), 64000)]
    inputs = frontend(
        chunks, sampling_rate=16000, return_attention_mask=True, padding="longest"
    )
    features, mask = inputs["input_features"], inputs["attention_mask"]
    frames = max(features.shape[-1], mask.shape[-1])
    rounded = ((frames + 15) // 16) * 16
    return (
        np.pad(features, ((0, 0), (0, 0), (0, rounded - features.shape[-1]))),
        np.pad(mask, ((0, 0), (0, rounded - mask.shape[-1]))),
    )


def load_model(key):
    backend, source = json.loads(key)
    if backend != "transformers":
        raise ValueError("Unsupported Higgs backend.")
    path, config = local_snapshot(source)
    return HiggsTranscriber(path, config)


class HiggsTranscriber:
    def __init__(self, path, config):
        import torch
        from torch import nn
        from transformers import (
            AutoTokenizer,
            GenerationConfig,
            Qwen3Config,
            Qwen3ForCausalLM,
            WhisperConfig,
            WhisperFeatureExtractor,
        )
        from transformers.models.whisper.modeling_whisper import WhisperEncoderLayer
        from safetensors import safe_open
        from accelerate import init_empty_weights

        self.torch, self.config = torch, config
        self.device = (
            "cuda"
            if torch.cuda.is_available()
            else "mps"
            if torch.backends.mps.is_available()
            else "cpu"
        )
        self.dtype = torch.bfloat16 if self.device in ("cuda", "mps") else torch.float32
        self.frontend = WhisperFeatureExtractor(
            feature_size=config["audio_encoder_config"]["num_mel_bins"]
        )
        self.tokenizer = AutoTokenizer.from_pretrained(
            path, local_files_only=True, trust_remote_code=False
        )
        self.prompt = "Transcribe the speech. Output only the spoken words in lowercase with no punctuation."
        self.prefix = self.tokenizer.encode(
            "<|im_start|>user\n" + self.prompt + "<|audio_bos|>",
            add_special_tokens=False,
        )
        self.suffix = self.tokenizer.encode(
            "<|audio_eos|><|im_end|>\n<|im_start|>assistant\n", add_special_tokens=False
        )
        self.no_thinking = self.tokenizer.encode(
            "<think>\n\n</think>\n\n", add_special_tokens=False
        )
        self.stop_ids = [
            self.tokenizer.convert_tokens_to_ids(s)
            for s in ("<|im_end|>", "<|endoftext|>")
        ]
        encoder_fields = (
            "num_mel_bins",
            "d_model",
            "encoder_layers",
            "encoder_attention_heads",
            "encoder_ffn_dim",
            "dropout",
            "attention_dropout",
            "activation_function",
            "activation_dropout",
            "max_source_positions",
        )
        encoder_config = WhisperConfig(
            **{k: config["audio_encoder_config"][k] for k in encoder_fields}
        )
        encoder_config._attn_implementation = "eager"
        text_fields = (
            "vocab_size",
            "hidden_size",
            "intermediate_size",
            "num_hidden_layers",
            "num_attention_heads",
            "num_key_value_heads",
            "head_dim",
            "hidden_act",
            "max_position_embeddings",
            "rms_norm_eps",
            "rope_theta",
            "attention_bias",
            "attention_dropout",
        )
        text_config = Qwen3Config(**{k: config["text_config"][k] for k in text_fields})
        text_config._attn_implementation = "eager"
        # The checkpoint has a distinct trained text head; retain both tensors.
        text_config.tie_word_embeddings = False

        class Encoder(nn.Module):
            def __init__(inner):
                super().__init__()
                dim = encoder_config.d_model
                inner.conv1 = nn.Conv1d(encoder_config.num_mel_bins, dim, 3, padding=1)
                inner.conv2 = nn.Conv1d(dim, dim, 3, stride=2, padding=1)
                inner.embed_positions = nn.Embedding(
                    encoder_config.max_source_positions, dim
                )
                inner.layers = nn.ModuleList(
                    [
                        WhisperEncoderLayer(encoder_config)
                        for _ in range(encoder_config.encoder_layers)
                    ]
                )
                inner.layer_norm = nn.LayerNorm(dim)

            def forward(inner, features, feature_mask):
                hidden = nn.functional.gelu(inner.conv1(features))
                hidden = nn.functional.gelu(inner.conv2(hidden)).transpose(1, 2)
                hidden = hidden + inner.embed_positions.weight[: hidden.shape[1]]
                lengths = (feature_mask.sum(-1) - 1) // 2 + 1
                allowed = (
                    torch.arange(hidden.shape[1], device=features.device)[None]
                    < lengths[:, None]
                )
                attention = allowed[:, None, None, :].expand(-1, 1, hidden.shape[1], -1)
                # Same eager encoder attention contract as the publisher's graph.
                for layer in inner.layers:
                    hidden = layer(hidden, attention_mask=attention)
                hidden = nn.functional.avg_pool1d(
                    hidden.transpose(1, 2), 2, stride=2
                ).transpose(1, 2)
                return inner.layer_norm(hidden), (lengths - 2) // 2 + 1

        class Projector(nn.Module):
            def __init__(inner):
                super().__init__()
                dim = encoder_config.d_model
                inner.temporal = nn.Conv1d(dim, dim, 3, 2, padding=1, groups=dim)
                inner.linear1 = nn.Linear(dim, 2048)
                inner.linear2 = nn.Linear(2048, text_config.hidden_size)

            def forward(inner, hidden):
                hidden = inner.temporal(hidden.transpose(1, 2)).transpose(1, 2)
                return inner.linear2(nn.functional.relu(inner.linear1(hidden)))

        with init_empty_weights():
            self.encoder, self.projector = Encoder(), Projector()
            self.decoder = Qwen3ForCausalLM(text_config)
        self.decoder.generation_config = GenerationConfig.from_pretrained(
            path, local_files_only=True
        )
        targets = {
            "audio_tower": (self.encoder, {}),
            "audio_encoder_proj": (self.projector, {}),
            "text": (self.decoder, {}),
        }
        index = json.loads((path / "model.safetensors.index.json").read_text())[
            "weight_map"
        ]
        ignored = {
            "audio_codebook_embeddings.weight",
            "audio_decoder_proj.audio_lm_head.weight",
        }
        for filename in sorted(set(index.values())):
            if (
                not isinstance(filename, str)
                or Path(filename).name != filename
                or not filename.endswith(".safetensors")
            ):
                raise ValueError("Unsafe Higgs shard name.")
            with safe_open(path / filename, framework="pt", device="cpu") as shard:
                for key in shard.keys():
                    if key not in index or index[key] != filename:
                        raise ValueError("Higgs shard disagrees with its index.")
                    if key in ignored:
                        continue
                    prefix, _, suffix = key.partition(".")
                    if prefix in ("audio_tower", "audio_encoder_proj"):
                        target, target_key = prefix, suffix
                    elif prefix in ("embed_tokens", "layers", "norm"):
                        target, target_key = "text", "model." + key
                    elif key == "audio_decoder_proj.text_lm_head.weight":
                        target, target_key = "text", "lm_head.weight"
                    else:
                        raise ValueError(f"Unsupported Higgs weight: {key}")
                    targets[target][1][target_key] = shard.get_tensor(key)
        for module, state in targets.values():
            module.load_state_dict(state, strict=True, assign=True)
            module.to(device=self.device, dtype=self.dtype).eval()
            state.clear()

    def transcribe(self, audio, text_policy="dictation"):
        torch = self.torch
        features, mask = audio_features(self.frontend, audio)
        features = torch.from_numpy(features).to(device=self.device, dtype=self.dtype)
        mask = torch.from_numpy(mask).to(self.device)
        suffix = self.suffix + (self.no_thinking if text_policy == "dictation" else [])
        with torch.inference_mode():
            hidden, lengths = self.encoder(features, mask)
            hidden = self.projector(hidden)
            lengths = (lengths - 1) // 2 + 1
            prefix = self.decoder.get_input_embeddings()(
                torch.tensor(self.prefix, device=self.device)
            )
            ending = self.decoder.get_input_embeddings()(
                torch.tensor(suffix, device=self.device)
            )
            embedded = torch.cat(
                [
                    prefix,
                    *(hidden[i, : int(length)] for i, length in enumerate(lengths)),
                    ending,
                ]
            )[None]
            if embedded.shape[1] + 512 > self.decoder.config.max_position_embeddings:
                raise TranscriptBlocked(
                    "Higgs audio exceeds the decoder context; no partial transcript was returned."
                )
            generated = self.decoder.generate(
                inputs_embeds=embedded,
                attention_mask=torch.ones(
                    embedded.shape[:2], dtype=torch.long, device=self.device
                ),
                max_new_tokens=512,
                use_cache=True,
                do_sample=False,
                eos_token_id=self.stop_ids,
                pad_token_id=self.config["pad_token_id"],
            )
        tokens = generated[0].tolist()
        if len(tokens) >= 512 and tokens[-1] not in self.stop_ids:
            raise TranscriptBlocked(
                "Higgs reached its 512-token output limit; no partial transcript was returned."
            )
        return normalize_text(self.tokenizer.decode(tokens, skip_special_tokens=False))


def dispose_model():
    import gc
    import torch

    gc.collect()
    if torch.cuda.is_available():
        torch.cuda.empty_cache()
    if torch.backends.mps.is_available():
        torch.mps.empty_cache()
