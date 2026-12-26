"""Behavioral generation/mutation checks; structural weights, no tensor inference."""
import json
from pathlib import Path
from unittest.mock import patch
from uuid import uuid4

from test_owned_tts import BindingFixtures
from vox_jot_mlx_tts.app import WarmModels
from vox_jot_mlx_tts.binding import ModelBinding


class GenerationTests(BindingFixtures):
    def setUp(self):
        super().setUp()
        self.loads, self.disposals = [], []
        self.models = WarmModels(
            lambda source: self.loads.append(source) or object(),
            lambda: self.disposals.append(True),
        )

    def test_warm_acquire_and_chunk_lease_do_no_filesystem_validation(self):
        lease = str(uuid4())
        self.acquire(self.models, "one", lease)
        self.models.release(lease)
        with patch.object(ModelBinding, "validate", side_effect=AssertionError("warm filesystem IO")):
            self.acquire(self.models, "one", lease)
            self.models.require(self.source("one"), lease)
            self.models.begin_stream(self.source("one"), lease)
            self.models.end_stream(lease)
        self.assertEqual(self.loads, [self.source("one")])

    def test_generation_change_at_same_path_reloads_only_after_prior_claims_end(self):
        lease = str(uuid4())
        self.acquire(self.models, "one", lease)
        changed = self.binding("one")
        changed["model_generation"] = "observed:" + str(uuid4())
        with self.assertRaises(RuntimeError):
            self.models.acquire(self.source("one"), str(uuid4()), None, changed)
        self.assertEqual(self.disposals, [])
        self.models.release(lease)
        self.models.acquire(self.source("one"), str(uuid4()), None, changed)
        self.assertEqual(self.loads, [self.source("one"), self.source("one")])
        self.assertEqual(self.disposals, [True])

    def test_invalid_new_receipt_preserves_old_idle_graph(self):
        lease = str(uuid4())
        self.acquire(self.models, "one", lease)
        self.models.release(lease)
        changed = self.binding("one")
        changed["model_generation"] = str(uuid4())
        root = Path(self.source("one"))
        (root / ".vox-jot-install.json").write_text(json.dumps(dict(schema=1, artifact_id=changed["artifact_id"], generation="other")))
        with self.assertRaises(ValueError):
            self.models.acquire(self.source("one"), str(uuid4()), None, changed)
        self.assertEqual((len(self.loads), self.disposals), (1, []))

    def test_receipt_artifact_generation_and_local_path_are_required(self):
        binding = self.binding("one")
        root = Path(binding["model_root"])
        binding["model_generation"] = str(uuid4())
        receipt = root / ".vox-jot-install.json"
        receipt.write_text(json.dumps(dict(schema=1, artifact_id=binding["artifact_id"], generation=binding["model_generation"])))
        ModelBinding.parse(self.source("one"), binding).validate()
        for key, value in [("artifact_id", "mlx_other:one"), ("model_generation", "wrong"), ("model_root", str(root.parent))]:
            bad = dict(binding, **{key: value})
            with self.subTest(field=key), self.assertRaises((ValueError, OSError)):
                ModelBinding.parse(self.source("one"), bad).validate()
        with self.assertRaises(ValueError):
            ModelBinding.parse("remote/repository", binding)
        with self.assertRaises(ValueError):
            ModelBinding.parse(self.source("one"), None)

    def test_retirement_rejects_active_claim_and_preserves_it(self):
        lease = str(uuid4())
        self.acquire(self.models, "one", lease)
        with self.assertRaises(RuntimeError):
            self.models.model_access("mlx_fixture:one", self.source("one"), 1, "retire")
        self.models.require(self.source("one"), lease)
        self.assertFalse(self.disposals)

    def test_idle_retirement_blocks_acquisition_until_commit_or_restore(self):
        for action in ["commit", "restore"]:
            with self.subTest(action=action):
                models = WarmModels(lambda source: object(), lambda: None)
                lease = str(uuid4())
                self.acquire(models, "one", lease)
                models.release(lease)
                result = models.model_access("mlx_fixture:one", self.source("one"), 1, "retire")
                self.assertEqual(result["revision"], 1)
                self.assertIsNone(models.model)
                with self.assertRaises(RuntimeError):
                    self.acquire(models, "one", lease)
                models.model_access("mlx_fixture:one", self.source("one"), 1, action)
                self.acquire(models, "one", lease)

    def test_late_retire_cannot_reopen_a_closed_revision(self):
        self.models.model_access("mlx_fixture:one", self.source("one"), 2, "restore")
        for revision in [1, 2]:
            with self.assertRaises(RuntimeError):
                self.models.model_access("mlx_fixture:one", self.source("one"), revision, "retire")
        self.acquire(self.models, "one", str(uuid4()))
        self.assertEqual(len(self.loads), 1)

    def test_unrelated_model_and_store_keep_their_existing_graph_and_claim(self):
        lease = str(uuid4())
        self.acquire(self.models, "two", lease)
        self.models.model_access("mlx_fixture:one", self.source("one"), 1, "retire")
        self.models.require(self.source("two"), lease)
        self.assertFalse(self.disposals)
        self.models.model_access("mlx_fixture:one", self.source("one"), 1, "commit")
        self.models.require(self.source("two"), lease)
        self.assertEqual(self.loads, [self.source("two")])

    def test_wrong_older_finish_cannot_close_a_newer_mutation(self):
        self.models.model_access("mlx_fixture:one", self.source("one"), 4, "retire")
        with self.assertRaises(RuntimeError):
            self.models.model_access("mlx_fixture:one", self.source("one"), 3, "restore")
        with self.assertRaises(RuntimeError):
            self.acquire(self.models, "one", str(uuid4()))
        self.models.model_access("mlx_fixture:one", self.source("one"), 4, "restore")
        self.acquire(self.models, "one", str(uuid4()))

    def test_receipt_links_and_missing_weights_fail_cold_admission(self):
        root = Path(self.source("one"))
        (root / "model.safetensors").unlink()
        with self.assertRaises(ValueError):
            self.acquire(self.models, "one", str(uuid4()))
        (root / "model.safetensors").write_text("weights")
        receipt = root / ".vox-jot-install.json"
        receipt.symlink_to(root / "config.json")
        with self.assertRaises(ValueError):
            self.acquire(self.models, "one", str(uuid4()))
        self.assertEqual(self.loads, [])

    def test_independent_stores_of_same_artifact_have_independent_mutation_reservations(self):
        artifact = self.binding("one")["artifact_id"]
        roots = [self.source("one"), self.source("two")]
        self.models.model_access(artifact, roots[0], 1, "retire")
        self.models.model_access(artifact, roots[1], 2, "retire")
        self.models.model_access(artifact, roots[1], 2, "commit")
        with self.assertRaises(RuntimeError):
            self.acquire(self.models, "one", str(uuid4()))
        self.models.model_access(artifact, roots[0], 1, "restore")
        self.acquire(self.models, "one", str(uuid4()))

    def test_expired_idle_graph_revalidates_cold_generation_before_loading(self):
        self.models.idle = 0
        lease = str(uuid4())
        self.acquire(self.models, "one", lease)
        self.models.release(lease)
        with patch.object(ModelBinding, "validate", side_effect=ValueError("cold validation")):
            with self.assertRaisesRegex(ValueError, "cold validation"):
                self.acquire(self.models, "one", str(uuid4()))
        self.assertIsNone(self.models.model)

    def test_mutation_tombstones_are_bounded_instead_of_accumulating_store_paths(self):
        for revision in range(1, 129):
            self.models.model_access("mlx_fixture:one", f"/store-{revision}", revision, "restore")
        self.assertEqual(len(self.models.mutations), 128)
        with self.assertRaisesRegex(RuntimeError, "identity limit"):
            self.models.model_access("mlx_fixture:one", "/store-extra", 129, "retire")
        self.assertEqual(len(self.models.mutations), 128)
