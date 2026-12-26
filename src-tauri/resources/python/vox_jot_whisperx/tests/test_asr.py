import json
from pathlib import Path
import struct
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch
from uuid import uuid4

import numpy as np
import yaml
from vox_jot_pyannote import MODELS as SPEAKER_MODELS
from fastapi.testclient import TestClient
from vox_jot_whisperx import MODEL_IDS, MODELS
from vox_jot_whisperx.models import WhisperAsr, validate_source, load_model, device_name
from vox_jot_whisperx.app import create_app
sys.path.insert(0, str(Path(__file__).resolve().parents[5] / "speech-runtime"))
from runtime.session import RuntimeSession


class AsrTests(unittest.TestCase):
    def fixture(self, root):
        for name in MODELS[MODEL_IDS[0]]["required_files"]:
            (root / name).write_bytes(b"fixture")
        (root / "config.json").write_text(json.dumps({"lang_ids": [50259], "alignment_heads": [[7, 0]]}))
        speaker = MODELS[MODEL_IDS[0]]["speaker"]
        descriptor = SPEAKER_MODELS[speaker["model_id"]]
        folder = root / speaker["folder"]
        for name in descriptor["required_files"]:
            path = folder / name;path.parent.mkdir(parents=True,exist_ok=True);path.write_bytes(b"fixture")
        (folder / "config.yaml").write_text(yaml.safe_dump({"pipeline":{"name":"pyannote.audio.pipelines.SpeakerDiarization", "params":{
            "clustering":"AgglomerativeClustering", **{component["parameter"]:component["upstream_reference"] for component in descriptor["components"]}}}}))

    def test_owned_native_subset_imports_and_silent_mel_math_remain_valid(self):
        import torch
        from vox_jot_whisperx.asr import FasterWhisperPipeline
        from vox_jot_whisperx.audio import log_mel_spectrogram
        self.assertTrue(callable(FasterWhisperPipeline))
        features=log_mel_spectrogram(np.zeros(16000,dtype=np.float32),128)
        self.assertEqual(features.shape,(128,100))
        torch.testing.assert_close(features,torch.full((128,100),-1.5))

    def test_original_vad_chunks_preserve_each_absolute_interval(self):
        from vox_jot_whisperx.vads.vad import Vad
        from vox_jot_whisperx.types import Segment
        chunks=Vad.merge_chunks([Segment(0,3,"A"),Segment(4,9,"A"),Segment(31,33,"B")],30,.5,.363)
        self.assertEqual(chunks,[{"start":0,"end":9,"segments":[(0,3),(4,9)]},
                                 {"start":31,"end":33,"segments":[(31,33)]}])

    def test_complete_local_snapshot_is_required_before_any_native_import(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory); self.fixture(root)
            self.assertEqual(validate_source(MODEL_IDS[0], str(root)), root)
            for name in MODELS[MODEL_IDS[0]]["required_files"]:
                before = (root / name).read_bytes(); (root / name).write_bytes(b"")
                with patch("vox_jot_whisperx.models.import_guarded_torch") as native:
                    with self.assertRaises(ValueError): load_model(json.dumps([MODEL_IDS[0], str(root)]))
                    native.assert_not_called()
                (root / name).write_bytes(before)

    def test_missing_combined_speaker_component_fails_canonical_readiness(self):
        with tempfile.TemporaryDirectory() as directory:
            root=Path(directory);self.fixture(root)
            (root/"speaker/embedding/pytorch_model.bin").unlink()
            with self.assertRaises(ValueError):validate_source(MODEL_IDS[0],str(root))

    def test_remote_alias_relative_path_and_invalid_config_do_not_load(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory); self.fixture(root)
            for model, source in [("large-v3", str(root)), ("Systran/faster-whisper-large-v3", str(root)), (MODEL_IDS[0], "relative")]:
                with self.assertRaises(ValueError): validate_source(model, source)
            (root / "config.json").write_text("{}")
            with self.assertRaises(ValueError): validate_source(MODEL_IDS[0], str(root))

    def test_native_batch_timestamps_plain_text_and_input_are_preserved(self):
        audio = np.zeros(16000, dtype=np.float32); seen=[]
        def transcribe(value, **options):
            seen.append((value, options))
            return {"segments": [{"start": .1, "end": .3, "text": " Hello  world "},
                                 {"start": .4, "end": .8, "text": "Vox Jot."}]}
        adapter = WhisperAsr(SimpleNamespace(transcribe=transcribe))
        result = adapter.transcribe(audio, "provider_text", True)
        self.assertIs(seen[0][0], audio); self.assertEqual(seen[0][1], {"batch_size": 8})
        self.assertEqual(result, {"text": "Hello  world Vox Jot.", "segments": [
            {"start_ms": 100, "end_ms": 300, "text": "Hello  world"},
            {"start_ms": 400, "end_ms": 800, "text": "Vox Jot."}]})
        self.assertNotIn("speaker_turns", result)

    def test_timing_is_not_synthesized_when_not_requested(self):
        pipeline=SimpleNamespace(transcribe=lambda *a, **kw: {"segments": [{"text": "Hello"}]})
        self.assertEqual(WhisperAsr(pipeline).transcribe(np.zeros(10), "provider_text"), {"text": "Hello", "segments": []})

    def test_padding_clips_and_outside_or_empty_segments_are_removed(self):
        pipeline=SimpleNamespace(transcribe=lambda *a, **kw: {"segments": [
            {"start": -.1, "end": 3, "text": "Hello"},
            {"start": 2, "end": 3, "text": "Outside"},
            {"start": .1, "end": .2, "text": " "}]})
        result=WhisperAsr(pipeline).transcribe(np.zeros(16000), "provider_text", True)
        self.assertEqual(result["segments"], [{"start_ms": 0, "end_ms": 1000, "text": "Hello"}])

    def test_silence_returns_empty_text_and_nonfinite_or_missing_timing_fails(self):
        empty=SimpleNamespace(transcribe=lambda *a, **kw: {"segments": []})
        self.assertEqual(WhisperAsr(empty).transcribe(np.zeros(100), "provider_text", True), {"text": "", "segments": []})
        for end in (float("nan"), float("inf")):
            pipeline=SimpleNamespace(transcribe=lambda *a, **kw: {"segments": [{"start": 0, "end": end, "text": "Text"}]})
            with self.assertRaises(ValueError): WhisperAsr(pipeline).transcribe(np.zeros(10), "provider_text", True)
        pipeline=SimpleNamespace(transcribe=lambda *a, **kw: {})
        with self.assertRaises(ValueError): WhisperAsr(pipeline).transcribe(np.zeros(10), "provider_text", True)

    def test_actual_ctranslate_resource_uses_cuda_or_cpu_and_never_metal(self):
        for count, expected in [(0,"cpu"),(1,"cuda")]:
            with patch.dict(sys.modules, {"ctranslate2": SimpleNamespace(get_cuda_device_count=lambda: count)}):
                self.assertEqual(device_name(), expected)

    def test_native_local_loader_has_no_remote_fallback_and_no_implicit_speaker(self):
        with tempfile.TemporaryDirectory() as directory:
            root=Path(directory);self.fixture(root)
            seen=[]; pipeline=SimpleNamespace()
            module=SimpleNamespace(load_model=lambda *a, **kw: (seen.append((a,kw)),pipeline)[1])
            with patch.dict(sys.modules,{"vox_jot_whisperx.asr":module}), patch("vox_jot_whisperx.models.import_guarded_torch"), \
                patch("vox_jot_whisperx.models.harden_lightning_checkpoint_loading") as guard, \
                patch("vox_jot_whisperx.models.local_vad",return_value="local-vad"):
                for device, compute in [("cpu","int8"),("cuda","float16")]:
                    result=load_model(json.dumps([MODEL_IDS[0],str(root)]),device=device)
                    self.assertIs(result.pipeline,pipeline)
                    self.assertEqual(seen[-1],((str(root),device),{"compute_type":compute,"local_files_only":True,"vad_model":"local-vad"}))
                self.assertEqual(guard.call_count,2)


class LifecycleTests(unittest.TestCase):
    def setUp(self):
        self.loads=[]; self.disposals=[]
        self.session=RuntimeSession(str(uuid4()),"test-private-token")
        self.headers={"authorization":"Bearer test-private-token","x-vox-jot-runtime-session":self.session.session_id}
        self.claim=str(uuid4());self.source="/models/whisper";self.backend=MODEL_IDS[0]
        def loader(key):
            self.loads.append(key)
            return WhisperAsr(SimpleNamespace(transcribe=lambda *a, **kw:{"segments":[{"start":0,"end":.1,"text":"Hello"}]}))
        self.app=create_app(self.session,loader,lambda:self.disposals.append(True))
        self.app.state.port=12345;self.client=TestClient(self.app)

    def claim_model(self):
        response=self.client.post("/runtime/models",headers=self.headers,json={"action":"acquire","model":self.source,"backend":self.backend,"lease_id":self.claim})
        self.assertEqual(response.status_code,200)

    def infer(self, pcm=None, lease=None):
        return self.client.post("/v1/audio/transcriptions/pcm",headers=self.headers,
            params={"model":self.source,"backend":self.backend,"lease_id":lease or self.claim,"collect_segments":"true","text_policy":"provider_text"},
            content=pcm if pcm is not None else struct.pack("<f",.1)*1600)

    def test_authenticated_protocol_and_wrong_session_do_not_prepare(self):
        self.assertEqual(self.client.get("/runtime/session").status_code,401)
        wrong={**self.headers,"x-vox-jot-runtime-session":str(uuid4())}
        self.assertEqual(self.client.get("/runtime/session",headers=wrong).status_code,401)
        result=self.client.get("/runtime/session",headers=self.headers).json()
        self.assertEqual(result["adapter"],"vox-jot-whisperx");self.assertEqual(result["execution_device"],"cpu")
        self.assertEqual(self.loads,[])

    def test_warm_pcm_and_release_reclaim_do_not_load_again(self):
        self.claim_model()
        for _ in range(2):
            response=self.infer();self.assertEqual(response.status_code,200)
            result=response.json();self.assertEqual(result["text"],"Hello")
            self.assertEqual(result["segments"],[{"start_ms":0,"end_ms":100,"text":"Hello"}])
            self.assertEqual(result["_vox_jot_timing_ms"]["model_load"],0)
        self.client.post("/runtime/models",headers=self.headers,json={"action":"release","lease_id":self.claim})
        self.claim=str(uuid4());self.claim_model();self.assertEqual(len(self.loads),1)

    def test_unknown_claim_empty_nonfinite_and_oversized_pcm_fail(self):
        self.claim_model()
        self.assertEqual(self.infer(lease=str(uuid4())).status_code,400)
        for pcm in (b"",b"odd",struct.pack("<f",float("nan"))):
            self.assertEqual(self.infer(pcm).status_code,400)
        response=self.client.post("/v1/audio/transcriptions/pcm",headers={**self.headers,"content-length":str(115200000*4+1)},params={"model":self.source,"backend":self.backend,"lease_id":self.claim},content=b"x")
        self.assertEqual(response.status_code,413)


if __name__ == "__main__":
    unittest.main()
