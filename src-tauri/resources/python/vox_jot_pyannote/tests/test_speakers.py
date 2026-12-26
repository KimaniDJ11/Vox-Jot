import json
from pathlib import Path
import struct
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch
from uuid import uuid4

import numpy as np
import torch
import yaml
from fastapi.testclient import TestClient
from vox_jot_pyannote import MODELS, MODEL_IDS
from vox_jot_pyannote.models import prepare_config, SpeakerPipeline, load_model
from vox_jot_pyannote.app import create_app
import sys
sys.path.insert(0, str(Path(__file__).resolve().parents[5] / "speech-runtime"))
from runtime.session import RuntimeSession


class AlgorithmTests(unittest.TestCase):
    def fixture(self, root, model):
        descriptor = MODELS[model]
        for name in descriptor["required_files"]:
            path = root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(b"fixture")
        config = {"pipeline": {"name": "pyannote.audio.pipelines.SpeakerDiarization", "params": {
            "clustering": "VBxClustering" if model == MODEL_IDS[0] else "AgglomerativeClustering",
            "embedding_batch_size": 32, "segmentation_batch_size": 32,
            **{c["parameter"]: c["upstream_reference"] for c in descriptor["components"]}}},
            "params": {"segmentation": {"min_duration_off": 0}, "clustering": {"threshold": .6}}}
        (root / "config.yaml").write_text(yaml.safe_dump(config))
        return config

    def test_all_components_and_original_hyperparameters_materialize_without_writes(self):
        for model in MODEL_IDS:
            with tempfile.TemporaryDirectory() as directory:
                root = Path(directory); original = self.fixture(root, model)
                before = (root / "config.yaml").read_bytes()
                config = prepare_config(model, str(root))
                self.assertEqual(config["params"], original["params"])
                for component in MODELS[model]["components"]:
                    local = config["pipeline"]["params"][component["parameter"]]
                    self.assertEqual(local["checkpoint"], str(root))
                    self.assertIs(local["token"], False)
                    self.assertEqual(local.get("subfolder"), None if component["folder"] == "." else component["folder"])
                self.assertEqual((root / "config.yaml").read_bytes(), before)
                self.assertFalse((root / ".vox-jot-runtime").exists())

    def test_incomplete_alias_and_relative_sources_fail_before_native_loading(self):
        with patch("vox_jot_pyannote.models.import_guarded_torch") as native:
            for model, root in [(MODEL_IDS[0], "/missing"), (MODEL_IDS[0], "relative"), ("pyannote/speaker-diarization-3.1", "/models")]:
                with self.assertRaises(ValueError): load_model(json.dumps([model, root]))
            native.assert_not_called()

    def test_missing_component_wrong_class_remote_override_and_preprocessor_are_rejected(self):
        for mutation in ("missing", "class", "remote", "preprocessor"):
            with tempfile.TemporaryDirectory() as directory:
                root = Path(directory); config = self.fixture(root, MODEL_IDS[0])
                if mutation == "missing": (root / "embedding/pytorch_model.bin").unlink()
                elif mutation == "class": config["pipeline"]["name"] = "untrusted.RemoteClass"
                elif mutation == "remote": config["pipeline"]["params"]["embedding"] = "unknown/remote"
                else: config["preprocessors"] = {"waveform": "unknown.shell"}
                (root / "config.yaml").write_text(yaml.safe_dump(config))
                with self.assertRaises(ValueError): prepare_config(MODEL_IDS[0], str(root))

    def test_waveform_standard_tracks_and_provenance_are_preserved(self):
        seen=[]
        class Annotation:
            def itertracks(self, yield_label):
                self.asserted=yield_label
                return iter([(SimpleNamespace(start=-.1,end=.2), "track", "A"),
                             (SimpleNamespace(start=.3,end=.6), "track", "B")])
        tracks=Annotation()
        def pipeline(value):
            seen.append(value); self.assertFalse(torch.is_grad_enabled())
            return SimpleNamespace(speaker_diarization=tracks)
        adapter=SpeakerPipeline(pipeline, MODEL_IDS[1], torch)
        audio = np.zeros(16000,dtype=np.float32); audio[:2] = [.25,-.5]
        output=adapter.diarize(audio)
        self.assertEqual(seen[0]["sample_rate"],16000)
        self.assertEqual(seen[0]["waveform"][0,:2].tolist(),[.25,-.5])
        self.assertTrue(tracks.asserted)
        self.assertEqual([(r["speaker_id"],r["start_ms"],r["end_ms"]) for r in output],[("A",0,200),("B",300,600)])
        self.assertTrue(all(r["source_model_id"]==MODEL_IDS[1] and r["confidence"] is None for r in output))

    def test_padding_turns_are_clipped_and_outside_turns_are_removed(self):
        annotation=SimpleNamespace(itertracks=lambda **kw: iter([
            (SimpleNamespace(start=.1,end=10),"x","A"),
            (SimpleNamespace(start=2,end=3),"x","B")]))
        turns=SpeakerPipeline(lambda value:annotation,MODEL_IDS[2],torch).diarize(np.zeros(16000,dtype=np.float32))
        self.assertEqual([(r["speaker_id"],r["start_ms"],r["end_ms"]) for r in turns],[("A",100,1000)])

    def test_nonfinite_tracks_fail_and_empty_tracks_are_valid(self):
        for end in (float("nan"),float("inf")):
            annotation=SimpleNamespace(itertracks=lambda **kw: iter([(SimpleNamespace(start=0,end=end),"x","A")]))
            with self.assertRaises(ValueError): SpeakerPipeline(lambda value:annotation,MODEL_IDS[2],torch).diarize(np.zeros(4,dtype=np.float32))
        annotation=SimpleNamespace(itertracks=lambda **kw: iter([]))
        self.assertEqual(SpeakerPipeline(lambda value:annotation,MODEL_IDS[2],torch).diarize(np.zeros(4,dtype=np.float32)),[])


class LifecycleTests(unittest.TestCase):
    def setUp(self):
        self.loads=[]; self.disposals=[];self.failed=False
        self.session=RuntimeSession(str(uuid4()),"private-test-token")
        self.headers={"authorization":"Bearer private-test-token","x-vox-jot-runtime-session":self.session.session_id}
        self.claim=str(uuid4());self.source="/models/local";self.backend=MODEL_IDS[0]
        def loader(key):
            self.loads.append(key)
            def diarize(audio):
                if self.failed: raise RuntimeError("inference failed")
                return [{"speaker_id":"A","start_ms":0,"end_ms":1,"confidence":None,"source_model_id":json.loads(key)[0]}]
            return SimpleNamespace(diarize=diarize)
        self.app=create_app(self.session,loader,lambda:self.disposals.append(True));self.app.state.port=1
        self.client=TestClient(self.app)

    def model(self,action="acquire",**extra):
        return self.client.post("/runtime/models",headers=self.headers,json={"action":action,"model":self.source,"backend":self.backend,"lease_id":self.claim,**extra})

    def pcm(self,pcm=struct.pack("<2f",.25,-.5),**params):
        return self.client.post("/v1/audio/diarization/pcm",headers=self.headers,content=pcm,params={"model":self.source,"backend":self.backend,"lease_id":self.claim,**params})

    def test_authentication_and_unknown_backends_never_prepare(self):
        for path in ("/runtime/models","/v1/audio/diarization/pcm"):
            self.assertEqual(self.client.post(path).status_code,401)
        self.assertEqual(self.model(backend="pyannote/speaker-diarization-3.1").status_code,400)
        self.assertFalse(self.loads)

    def test_warm_repeated_pcm_and_release_reclaim_keep_one_pipeline(self):
        self.assertEqual(self.model().status_code,200)
        for _ in range(3):
            r=self.pcm();self.assertEqual(r.status_code,200)
            self.assertEqual(r.json()["speaker_turns"][0]["source_model_id"],self.backend)
            self.assertEqual(r.json()["_vox_jot_timing_ms"]["model_load"],0)
        self.model("release");self.claim=str(uuid4());self.model()
        self.assertEqual(len(self.loads),1)

    def test_active_claim_and_stream_block_replacement_release_and_concurrent_pcm(self):
        self.model()
        self.assertEqual(self.model(backend=MODEL_IDS[1]).status_code,409)
        models=self.app.state.models;key=json.dumps([self.backend,self.source],separators=(",",":"))
        models.begin_stream(key,self.claim)
        self.assertEqual(self.model("release").status_code,409)
        self.assertEqual(self.pcm().status_code,409)
        models.end_stream(self.claim)

    def test_idle_and_explicit_unload_clear_the_cache(self):
        self.model();self.model("release",unload=True)
        self.assertIsNone(self.app.state.models.model)
        self.model();self.model("release")
        self.app.state.models.released_at=0;self.app.state.models.expire()
        self.assertIsNone(self.app.state.models.model)
        self.assertEqual(len(self.disposals),2)

    def test_invalid_pcm_rate_and_inference_failure_do_not_publish_turns(self):
        self.model()
        for body,params in [(b"x",{}),(struct.pack("<f",float("nan")),{}),(struct.pack("<f",0),{"sample_rate":8000})]:
            self.assertEqual(self.pcm(body,**params).status_code,400)
        self.failed=True;self.assertEqual(self.pcm().status_code,502)
        self.assertIsNone(self.app.state.models.stream_lease)


if __name__=="__main__":unittest.main()
