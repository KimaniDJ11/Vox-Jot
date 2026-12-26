import json
from pathlib import Path
import struct
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch
from uuid import uuid4

REPO = Path(__file__).resolve().parents[5]
sys.path.insert(0, str(REPO / "speech-runtime"))
sys.path.insert(0, str(Path(__file__).resolve().parents[2]))

import numpy as np
from fastapi.testclient import TestClient
from runtime.session import RuntimeSession
from vox_jot_transformers_asr import MODEL_IDS, PROTOCOL
from vox_jot_transformers_asr.app import create_app
from vox_jot_transformers_asr.models import (
    GRANITE_PROMPT, NativeAsr, load_model, validate_source,
)
from vox_jot_torch_guards import import_guarded_torch
from vox_jot_transcription_text import normalize_text
from vox_jot_owned_pcm import TranscriptBlocked


class Inputs(dict):
    def to(self, *args, **kwargs):
        self.moves.append((args, kwargs))
        return self


class AlgorithmTests(unittest.TestCase):
    def exercise(self, model_id):
        torch = import_guarded_torch()
        processor_calls, chat, decodes, generations = [], [], [], []
        inputs = Inputs(input_ids=torch.tensor([[1, 2, 3]]), audio_chunk_index="original-index")
        inputs.moves = []

        class Processor:
            def __init__(self):
                self.tokenizer = SimpleNamespace(
                    apply_chat_template=lambda messages, **options: chat.append((messages, options)) or "prepared-prompt",
                    batch_decode=lambda output, **options: decodes.append((output, options)) or ["  <|channel|>finalVox Jot\nworks.  "],
                )
            def __call__(self, *args, **options):
                inputs["audio_chunk_index"] = "original-index"
                processor_calls.append((args, options)); return inputs
            def decode(self, output, **options):
                decodes.append((output, options)); return ["Vox Jot works."]

        def generate(**options):
            self.assertFalse(torch.is_grad_enabled())
            generations.append(options)
            return torch.tensor([[1, 2, 3, 10, 11]])
        model = SimpleNamespace(device="cpu", dtype=torch.float32, generate=generate)
        adapter = NativeAsr(model_id, Processor(), model, torch, "cpu")
        audio = np.array([.25, -.5], dtype="<f4")
        for _ in range(2):
            self.assertEqual(adapter.transcribe(audio, "provider_text"), "Vox Jot works.")
        self.assertEqual(len(processor_calls), 2)
        if model_id == MODEL_IDS[0]:
            self.assertEqual(len(chat), 1)
            self.assertEqual(chat[0], ([{"role": "user", "content": GRANITE_PROMPT}], {"tokenize": False, "add_generation_prompt": True}))
            self.assertEqual(processor_calls[0][0][0], "prepared-prompt")
            self.assertEqual(processor_calls[0][0][1].tolist(), [[.25, -.5]])
            self.assertEqual(processor_calls[0][1], {"device": "cpu", "return_tensors": "pt"})
            self.assertEqual(decodes[0], ([[10, 11]], {"add_special_tokens": False, "skip_special_tokens": True}))
            self.assertEqual({k: generations[0][k] for k in ["max_new_tokens", "do_sample", "num_beams"]}, {"max_new_tokens": 512, "do_sample": False, "num_beams": 1})
        else:
            self.assertFalse(chat)
            self.assertIs(processor_calls[0][0][0], audio)
            self.assertEqual(processor_calls[0][1], {"language": "en", "punctuation": True, "sampling_rate": 16000, "return_tensors": "pt"})
            self.assertEqual(inputs.moves[0], (("cpu",), {"dtype": torch.float32}))
            self.assertEqual(decodes[0][1], {"skip_special_tokens": True, "audio_chunk_index": "original-index", "language": "en"})
            self.assertEqual(generations[0]["max_new_tokens"], 256)
            self.assertNotIn("audio_chunk_index", generations[0])

    def test_granite_keeps_pcm_prompt_token_offset_and_generation_policy(self):
        self.exercise(MODEL_IDS[0])

    def test_cohere_keeps_chunk_reassembly_and_generation_policy(self):
        self.exercise(MODEL_IDS[1])

    def test_alias_relative_and_incomplete_sources_fail_before_model_import(self):
        with patch("vox_jot_transformers_asr.models.import_guarded_torch") as torch:
            for model, source in [("CohereLabs/cohere-transcribe-03-2026", "/models"), (MODEL_IDS[0], "relative"), (MODEL_IDS[1], "/missing")]:
                with self.assertRaises(ValueError): load_model(json.dumps([model, source]))
            torch.assert_not_called()

    def test_native_type_and_all_confined_safetensor_shards_are_required(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            for name in ["tokenizer_config.json", "tokenizer.json", "processor_config.json", "preprocessor_config.json", "chat_template.jinja"]: (root / name).write_text("{}")
            (root / "config.json").write_text(json.dumps({"model_type": "granite_speech"}))
            index = root / "model.safetensors.index.json"
            for name in ["missing.safetensors", "../outside.safetensors", "/outside.safetensors", "unsafe.bin"]:
                index.write_text(json.dumps({"weight_map": {"parameter": name}}))
                with self.assertRaises(ValueError): validate_source(MODEL_IDS[0], root)
            (root / "weights.safetensors").write_bytes(b"fixture")
            index.write_text(json.dumps({"weight_map": {"parameter": "weights.safetensors"}}))
            self.assertEqual(validate_source(MODEL_IDS[0], root), root)
            with self.assertRaises(ValueError): validate_source(MODEL_IDS[1], root)

    def test_shared_text_normalization_preserves_structured_provider_results(self):
        self.assertEqual(normalize_text({"answer": [" hello ", "world\nagain"]}), "hello world again")
        self.assertEqual(normalize_text("reasoning<|channel|>finalspoken text"), "spoken text")
        self.assertEqual(normalize_text(None), "")

    def test_generation_cap_without_eos_is_blocked_and_complete_peers_are_preserved(self):
        model = SimpleNamespace(generation_config=SimpleNamespace(eos_token_id=2))
        adapter = NativeAsr(MODEL_IDS[1], None, model, None, "cpu")
        tokens = lambda rows: SimpleNamespace(tolist=lambda: rows)
        for rows in [[[4] * 256], [[4] * 255 + [2], [4] * 256]]:
            with self.assertRaises(TranscriptBlocked): adapter.completed_tokens(tokens(rows), 256)
        self.assertEqual(adapter.completed_tokens(tokens([[4] * 255 + [2]]),256), [[4] * 255 + [2]])
        self.assertEqual(adapter.completed_tokens(tokens([[7,8,4,2]]),256,2),[[4,2]])


class LifecycleTests(unittest.TestCase):
    def setUp(self):
        self.loads, self.calls, self.disposals = [], [], []
        self.failure = False
        self.session = RuntimeSession(str(uuid4()), "private-test-token")
        self.headers = {"authorization": "Bearer private-test-token", "x-vox-jot-runtime-session": self.session.session_id}
        self.claim, self.peer = str(uuid4()), str(uuid4())
        self.source, self.backend = "/models/canonical", MODEL_IDS[0]
        def loader(key):
            self.loads.append(key)
            return SimpleNamespace(transcribe=self.transcribe)
        self.app = create_app(self.session, loader, lambda: self.disposals.append(True))
        self.app.state.port = 1
        self.client = TestClient(self.app)

    def transcribe(self, audio, text_policy):
        self.calls.append((audio.copy(), text_policy))
        if self.failure: raise RuntimeError("Native inference failed")
        if getattr(self, "blocked", False): raise TranscriptBlocked("generation limit")
        return "Vox Jot works."

    def model(self, action="acquire", claim=None, **options):
        return self.client.post("/runtime/models", headers=self.headers,
            json={"action": action, "model": self.source, "backend": self.backend, "lease_id": claim or self.claim, **options})

    def pcm(self, data=None, **options):
        return self.client.post("/v1/audio/transcriptions/pcm", headers=self.headers,
            content=data if data is not None else struct.pack("<2f", .25, -.5),
            params={"model": self.source, "backend": self.backend, "lease_id": self.claim, "text_policy": "provider_text", **options})

    def test_authentication_precedes_prepare_and_pcm(self):
        for endpoint in ["/runtime/models", "/v1/audio/transcriptions/pcm"]:
            self.assertEqual(self.client.post(endpoint).status_code, 401)
        self.assertFalse(self.loads); self.assertFalse(self.calls)
        self.assertEqual(self.client.post("/runtime/models", headers={**self.headers, "x-vox-jot-runtime-session": str(uuid4())}, json={}).status_code, 401)

    def test_repeated_pcm_and_release_reclaim_keep_one_model_and_no_temp_audio(self):
        self.assertEqual(self.model().status_code, 200)
        for _ in range(3):
            response = self.pcm(); self.assertEqual(response.status_code, 200)
            self.assertEqual(response.json()["text"], "Vox Jot works.")
            self.assertEqual(response.json()["lease_id"], self.claim)
            self.assertEqual(response.json()["_vox_jot_timing_ms"]["model_load"], 0)
            self.assertEqual(response.json()["_vox_jot_timing_ms"]["temp_wav_write"], 0)
        self.assertEqual(len(self.loads), 1)
        self.assertEqual(self.calls[0][0].tolist(), [.25, -.5]); self.assertEqual(self.calls[0][1], "provider_text")
        self.assertTrue(self.model("release").json()["released"])
        self.assertEqual(self.pcm().status_code, 400)
        self.assertEqual(self.model(claim=self.peer).status_code, 200)
        self.assertEqual(len(self.loads), 1)

    def test_live_claim_prevents_replacement_and_active_inference_prevents_release(self):
        self.model()
        self.assertEqual(self.model(backend=MODEL_IDS[1]).status_code, 409)
        models = self.app.state.models
        models.begin_stream(json.dumps([self.backend, self.source], separators=(",", ":")), self.claim)
        self.assertEqual(self.model("release").status_code, 409)
        self.assertEqual(self.pcm().status_code, 409)
        models.end_stream(self.claim)

    def test_idle_replacement_and_explicit_unload_release_prior_model(self):
        self.model(); self.model("release")
        self.assertEqual(self.model(backend=MODEL_IDS[1], claim=self.peer).status_code, 200)
        self.assertEqual(len(self.disposals), 1); self.assertEqual(len(self.loads), 2)
        self.model("release", claim=self.peer)
        self.app.state.models.released_at -= 31; self.app.state.models.expire()
        self.assertIsNone(self.app.state.models.model); self.assertEqual(len(self.disposals), 2)
        self.model(); self.model("release", unload=True)
        self.assertIsNone(self.app.state.models.model)

    def test_invalid_pcm_policy_backend_and_claim_do_not_enter_inference(self):
        self.model()
        for data, options in [(b"", {}), (b"x", {}), (struct.pack("<f", float("nan")), {}), (None, {"sample_rate": 48000}), (None, {"backend": "transformers"}), (None, {"lease_id": str(uuid4())}), (None, {"text_policy": "unknown"})]:
            self.assertEqual(self.pcm(data, **options).status_code, 400)
        self.assertFalse(self.calls)

    def test_oversize_payload_is_rejected_before_inference(self):
        with patch.dict(PROTOCOL, {"max_pcm_samples": 1}):
            app = create_app(self.session, lambda key: SimpleNamespace(transcribe=self.transcribe), lambda: None)
        app.state.port = 1; self.client = TestClient(app); self.model()
        self.assertEqual(self.pcm().status_code, 413); self.assertFalse(self.calls)

    def test_inference_failure_and_disposal_failure_cannot_confirm_readiness(self):
        self.model(); self.failure = True
        self.assertEqual(self.pcm().status_code, 502)
        self.assertEqual(self.model(claim=self.peer).status_code, 502)
        self.assertTrue(self.app.state.models.failure)
        self.app.state.models.failure = None
        self.app.state.models.dispose = lambda: (_ for _ in ()).throw(RuntimeError("cleanup failed"))
        self.assertEqual(self.model("release", unload=True).status_code, 502)

    def test_drained_incomplete_transcript_is_blocked_without_evicting_warm_model(self):
        self.model(); self.blocked = True
        self.assertEqual(self.pcm().status_code, 422)
        self.assertFalse(self.app.state.models.failure)
        self.blocked = False
        self.assertEqual(self.pcm().status_code, 200)
        self.assertEqual(len(self.loads), 1)


class ProjectorTests(unittest.TestCase):
    def test_multiple_clips_windows_and_padding_match_independent_window_reference(self):
        torch = import_guarded_torch()
        from vox_jot_transformers_asr.projector import GraniteAudioProjector
        batches = []
        class Qformer(torch.nn.Module):
            def forward(self, *, query_embeds, encoder_hidden_states, **options):
                batches.append(query_embeds.shape[0])
                return SimpleNamespace(last_hidden_state=query_embeds + encoder_hidden_states.mean(dim=1, keepdim=True))
        trained = SimpleNamespace(window_size=6, downsample_rate=2, training=False,
            query=torch.nn.Parameter(torch.ones(1,3,4)), qformer=Qformer(), linear=torch.nn.Identity())
        projector = GraniteAudioProjector(trained)
        self.assertIs(projector.query, trained.query); self.assertIs(projector.qformer, trained.qformer)
        self.assertFalse(projector.training)
        for clips, frames in [(1,1),(1,6),(1,7),(1,132),(2,13)]:
            audio = torch.arange(clips*frames*4, dtype=torch.float32).reshape(clips,frames,4)
            outputs = projector(audio)
            reference=[]
            for clip in audio:
                windows=[]
                for offset in range(0,frames,6):
                    block=clip[offset:offset+6]
                    block=torch.nn.functional.pad(block,(0,0,0,6-block.shape[0]))
                    windows.append(trained.query[0] + block.mean(dim=0))
                reference.append(torch.cat(windows,dim=0))
            self.assertTrue(torch.equal(outputs,torch.stack(reference)))
            self.assertEqual(batches[-1], clips*((frames+5)//6))

    def test_invalid_query_window_input_and_partial_projection_are_rejected(self):
        torch=import_guarded_torch()
        from vox_jot_transformers_asr.projector import GraniteAudioProjector
        trained=SimpleNamespace(window_size=6,downsample_rate=2,training=False,
            query=torch.nn.Parameter(torch.ones(1,3,4)),qformer=torch.nn.Identity(),linear=torch.nn.Identity())
        projector=GraniteAudioProjector(trained)
        with self.assertRaises(ValueError): projector(torch.empty(1,0,4))
        trained.downsample_rate=4
        with self.assertRaises(ValueError): GraniteAudioProjector(trained)


if __name__ == "__main__": unittest.main()
