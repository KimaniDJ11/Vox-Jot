"""Atomic setup and actual isolated Python/child leases, not Speech inference."""
from dataclasses import dataclass, replace
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from unittest import mock
import zipfile

from vox_jot_speech.binding import ModelBinding
from vox_jot_speech.config import ENGINE_BY_IDENTITY, RuntimeConfig
from vox_jot_speech.environments import Claim, Environments, python_path
from vox_jot_speech.preparation import Preparation, PreparationCancelled
from vox_jot_speech.provider_environment import ProviderEnvironment, plan as provider_plan
from vox_jot_speech.worker_host import WorkerHost, WorkerProcess


class ControlledEnvironment:
    """Explicit process-start seam for lifecycle tests, not executable readiness."""
    def __init__(self, path):
        self.python = Path(path)
        self.close = mock.Mock()

    def spawn(self, command, **kwargs):
        return subprocess.Popen(command, **kwargs)


@dataclass(frozen=True)
class Recipe:
    revision: str = "a"
    provider_id: str = "kokoro"
    model_id: str = "kokoro-82m-v1.0"

    @property
    def descriptor(self):
        return {"controlled_recipe": self.revision, "provider_id": self.provider_id, "model_id": self.model_id}


def wait_until(predicate, timeout=5):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if predicate(): return
        time.sleep(0.003)
    raise AssertionError("Controlled preparation did not reach its expected state")


class EnvironmentsTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix="vox-jot-environments-")
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        self.store = Environments(self.root / "environments")
        self.recipe = Recipe()
        self.operation = Preparation()
        self.created = []

    def build(self, python):
        # Structural tests do not claim this text file is real Python. The
        # actual isolated interpreter/wheel/import test below exercises that.
        python.parent.mkdir(parents=True, exist_ok=True)
        python.write_text("controlled environment fixture")
        self.created.append(python)

    def prepare(self, recipe=None, operation=None, build=None):
        lease = self.store.prepare(recipe or self.recipe, operation or self.operation, build or self.build)
        self.addCleanup(lease.close)
        return lease

    def pointer(self):
        return self.store.root / self.recipe.provider_id / self.recipe.model_id / "active.json"

    def test_validated_generation_is_stable_and_reused_after_restart_without_setup(self):
        first = self.prepare()
        pointer = self.pointer().read_bytes()
        restarted = Environments(self.store.root)
        with mock.patch.object(self, "build", side_effect=AssertionError("cached environment was rebuilt")):
            second = restarted.prepare(self.recipe, Preparation(), self.build)
        self.addCleanup(second.close)
        self.assertEqual(first.python, second.python)
        self.assertEqual(self.pointer().read_bytes(), pointer)
        self.assertEqual(len(self.created), 1)
        self.assertEqual(first.python.parent.parent, first.root)

    def test_failed_or_cancelled_setup_preserves_pointer_and_usable_prior_bytes(self):
        first = self.prepare()
        pointer = self.pointer().read_bytes()
        for failure in (RuntimeError("injected provider install failure"), PreparationCancelled()):
            failed = []
            def build(python):
                self.build(python)
                failed.append(python.parent.parent)
                raise failure
            with self.subTest(failure=type(failure).__name__), self.assertRaises(type(failure)):
                self.prepare(Recipe("failed"), build=build)
            self.assertEqual(self.pointer().read_bytes(), pointer)
            self.assertEqual(first.python.read_text(), "controlled environment fixture")
            self.assertFalse(failed[0].exists())
        self.assertIsNone(self.operation.environment)

    def test_pre_cancelled_operation_creates_no_environment(self):
        self.operation.cancelled.set()
        with self.assertRaises(PreparationCancelled): self.prepare()
        self.assertFalse(self.store.root.exists())

    def test_owner_construction_defers_all_environment_filesystem_work(self):
        with mock.patch.object(Path, "resolve", side_effect=AssertionError("startup probed environment files")), mock.patch.object(Path, "mkdir", side_effect=AssertionError("startup created environment files")):
            owner = Environments(Path("/controlled/deferred-environments"))
        self.assertEqual(owner.root, Path("/controlled/deferred-environments"))

    def test_activation_write_failure_keeps_prior_and_retry_reuses_validated_generation(self):
        prior = self.prepare()
        pointer = self.pointer().read_bytes()
        from vox_jot_speech import environments
        real = environments._atomic
        def atomic(path, value):
            if path.name == "active.json": raise OSError("injected activation write failure")
            return real(path, value)
        with mock.patch.object(environments, "_atomic", side_effect=atomic), self.assertRaisesRegex(OSError, "activation"):
            self.prepare(Recipe("replacement"))
        self.assertEqual(self.pointer().read_bytes(), pointer)
        self.assertTrue(prior.python.is_file())
        replacement = self.prepare(Recipe("replacement"))
        self.assertEqual(len(self.created), 2)
        self.assertNotEqual(prior.root, replacement.root)
        self.assertEqual(json.loads(self.pointer().read_text())["previous"]["generation"], prior.root.name)

    def test_error_after_pointer_rename_cannot_delete_the_new_active_environment(self):
        prior = self.prepare()
        from vox_jot_speech import environments
        real = environments._atomic
        def uncertain(path, value):
            real(path, value)
            if path.name == "active.json": raise OSError("injected post-rename durability failure")
        with mock.patch.object(environments, "_atomic", side_effect=uncertain), self.assertRaisesRegex(OSError, "durability"):
            self.prepare(Recipe("replacement"))
        active = json.loads(self.pointer().read_text())["current"]
        self.assertTrue(python_path(prior.root.parent / active["generation"]).is_file())
        with mock.patch.object(self, "build", side_effect=AssertionError("validated generation was reinstalled")):
            recovered = self.prepare(Recipe("replacement"))
        self.assertEqual(recovered.root.name, active["generation"])
        self.assertTrue(prior.python.is_file())

    def test_cancel_after_atomic_activation_does_not_delete_the_committed_generation(self):
        prior = self.prepare()
        operation = Preparation()
        from vox_jot_speech import environments
        real = environments._atomic
        def atomic(path, value):
            real(path, value)
            if path.name == "active.json": operation.cancelled.set()
        with mock.patch.object(environments, "_atomic", side_effect=atomic), self.assertRaises(PreparationCancelled):
            self.prepare(Recipe("replacement"), operation=operation)
        current = json.loads(self.pointer().read_text())["current"]
        self.assertNotEqual(current["generation"], prior.root.name)
        self.assertTrue(python_path(prior.root.parent / current["generation"]).is_file())
        with mock.patch.object(self, "build", side_effect=AssertionError("committed environment was rebuilt")):
            lease = self.prepare(Recipe("replacement"), operation=Preparation())
        self.assertEqual(lease.root.name, current["generation"])

    def test_old_live_child_lease_prevents_collection_until_actual_exit(self):
        prior = self.prepare()
        marker = self.root / "child-started"
        child = prior.spawn([sys.executable, "-c", "from pathlib import Path; import sys,time; Path(sys.argv[1]).touch(); time.sleep(60)", str(marker)])
        try:
            wait_until(marker.exists)
            prior.close()
            second = self.prepare(Recipe("b")); second.close()
            self.prepare(Recipe("c"))
            self.assertTrue(prior.python.is_file(), "live child lost its environment")
            child.terminate(); child.wait(timeout=5)
            self.prepare(Recipe("c"))
            self.assertFalse(prior.root.exists())
        finally:
            if child.poll() is None: child.kill(); child.wait(timeout=5)

    def test_retention_keeps_current_rollback_and_live_generations_only(self):
        first = self.prepare()
        leases = [self.prepare(Recipe(str(i))) for i in range(4)]
        for lease in leases: lease.close()
        self.prepare(Recipe("3"))
        self.assertEqual(len(list(first.root.parent.iterdir())), 3)
        first.close()
        self.prepare(Recipe("3"))
        self.assertEqual(len(list(first.root.parent.iterdir())), 2)
        previous = self.prepare(Recipe("2"))
        self.assertEqual(previous.root, leases[-2].root)

    def test_damaged_pointer_recovers_completed_receipt_and_partial_install_rebuilds(self):
        prior = self.prepare(); prior.close()
        self.pointer().write_text("{broken")
        with mock.patch.object(self, "build", side_effect=AssertionError("validated environment was rebuilt")):
            recovered = self.prepare()
        self.assertEqual(recovered.root, prior.root)
        recovered.close()
        (prior.root / "receipt.json").write_text("{broken")
        repaired = self.prepare()
        self.assertNotEqual(repaired.root, prior.root)

    def test_queued_cancel_does_not_change_pointer_or_block_an_unrelated_model(self):
        entered, release = threading.Event(), threading.Event()
        results, errors = [], []
        def build(python):
            entered.set(); self.assertTrue(release.wait(5)); self.build(python)
        def prepare():
            try: results.append(self.prepare(build=build))
            except BaseException as error: errors.append(error)
        first = threading.Thread(target=prepare); first.start(); self.assertTrue(entered.wait(3))
        cancelled, waiting = Preparation(), threading.Event()
        queued_errors = []
        original = Claim.try_open
        def opening(path, **kwargs):
            claim = original(path, **kwargs)
            if threading.current_thread().name == "cancelled-env-waiter" and claim is None:
                waiting.set()
            return claim
        def queued():
            try: self.prepare(operation=cancelled)
            except BaseException as error: queued_errors.append(error)
        with mock.patch.object(Claim, "try_open", side_effect=opening):
            second = threading.Thread(target=queued, name="cancelled-env-waiter"); second.start()
            self.assertTrue(waiting.wait(3)); cancelled.cancelled.set(); second.join(2)
        self.assertFalse(second.is_alive()); self.assertIsInstance(queued_errors[0], PreparationCancelled)
        self.assertFalse(self.pointer().exists())
        other = self.prepare(Recipe(provider_id="supertonic", model_id="supertonic-3"))
        self.assertTrue(other.python.exists())
        release.set(); first.join(5); self.assertFalse(first.is_alive()); self.assertFalse(errors)
        self.assertEqual(len(results), 1)

    def test_same_model_concurrent_preparations_share_one_completed_generation(self):
        entered, release = threading.Event(), threading.Event()
        results, errors = [], []
        def build(python): entered.set(); self.assertTrue(release.wait(5)); self.build(python)
        def prepare():
            try: results.append(self.prepare(operation=Preparation(), build=build))
            except BaseException as error: errors.append(error)
        first, second = threading.Thread(target=prepare), threading.Thread(target=prepare)
        first.start(); self.assertTrue(entered.wait(3)); second.start(); release.set()
        first.join(5); second.join(5)
        self.assertFalse(first.is_alive() or second.is_alive()); self.assertFalse(errors)
        self.assertEqual(results[0].root, results[1].root); self.assertEqual(len(self.created), 1)

    def test_undrained_setup_retains_claim_and_refuses_unsafe_collection(self):
        created = []
        def failed(python):
            self.build(python); created.append(python.parent.parent)
            self.operation.poisoned = True
            raise RuntimeError("child not drained")
        with self.assertRaisesRegex(RuntimeError, "not drained"): self.prepare(build=failed)
        claim = Claim.try_open(created[0] / "lease.lock", exclusive=True)
        self.assertIsNone(claim)
        self.assertEqual(len(self.store._undrained), 1)
        self.store._undrained.pop().close()
        self.operation = Preparation()
        self.prepare()
        self.assertFalse(created[0].exists())

    def test_generation_and_receipt_symlinks_cannot_escape_the_store(self):
        if os.name == "nt": self.skipTest("requires symlink privilege; Windows remains acceptance work")
        lease = self.prepare(); lease.close()
        receipt = lease.root / "receipt.json"
        target = self.root / "private.json"; target.write_text("private fixture")
        receipt.unlink(); receipt.symlink_to(target)
        with self.assertRaisesRegex(RuntimeError, "receipt"): self.prepare()
        self.assertEqual(target.read_text(), "private fixture")

    def test_actual_isolated_python_install_import_and_restart_are_not_relocated(self):
        wheel = self.root / "vox_jot_environment_fixture-1.0-py3-none-any.whl"
        with zipfile.ZipFile(wheel, "w") as package:
            package.writestr("vox_jot_environment_fixture.py", "VALUE = 'owned-generation'\n")
            prefix = "vox_jot_environment_fixture-1.0.dist-info/"
            package.writestr(prefix + "METADATA", "Metadata-Version: 2.1\nName: vox-jot-environment-fixture\nVersion: 1.0\n")
            package.writestr(prefix + "WHEEL", "Wheel-Version: 1.0\nGenerator: VoxJot-controlled-test\nRoot-Is-Purelib: true\nTag: py3-none-any\n")
            package.writestr(prefix + "RECORD", "")
        env = WorkerHost(RuntimeConfig(self.root, self.root, None))._child_env()
        def build(python):
            self.operation.run([sys.executable, "-m", "venv", "--without-pip", str(python.parent.parent)], env=env, quiet=True)
            self.operation.run([sys.executable, "-m", "pip", "--python", str(python), "install", "--no-index", "--no-deps", str(wheel)], env=env, quiet=True)
            self.operation.run([str(python), "-c", "import sys; from pathlib import Path; import vox_jot_environment_fixture as f; assert f.VALUE == 'owned-generation'; assert Path(sys.prefix).resolve() == Path(sys.argv[1]).resolve()", str(python.parent.parent)], env=env, quiet=True)
        lease = self.prepare(build=build)
        wheel.unlink()  # The running environment no longer needs its installer.
        self.assertFalse(self.operation.has_children())
        restarted = Environments(self.store.root)
        cached = restarted.prepare(self.recipe, Preparation(), lambda _:self.fail("restart reinstalled dependencies"))
        self.addCleanup(cached.close)
        self.assertEqual(cached.python, lease.python)
        child = cached.spawn([str(cached.python), "-c", "import vox_jot_environment_fixture as f; print(f.VALUE)"], env=env, stdout=subprocess.PIPE, text=True)
        output, _ = child.communicate(timeout=10)
        self.assertEqual((child.returncode, output.strip()), (0, "owned-generation"))

    def test_each_provider_recipe_owns_installation_probe_and_binding_identity(self):
        for spec in ENGINE_BY_IDENTITY.values():
            with self.subTest(provider=spec.provider_id, model=spec.model_id):
                binding = ModelBinding(spec.provider_id, spec.model_id, self.root, self.root, "observed:test")
                recipe = provider_plan(spec, binding, self.root)
                self.assertTrue(recipe.packages); self.assertTrue(recipe.probe)
                self.assertTrue(all("-e" not in group for group in recipe.packages))
                descriptor = recipe.descriptor
                self.assertNotEqual(descriptor, replace(recipe, binding=replace(binding, model_generation="observed:next")).descriptor)
                self.assertEqual(descriptor["model_binding"]["provider_id"], spec.provider_id)
                calls = []
                operation = mock.Mock()
                operation.run.side_effect = lambda command, **kwargs: calls.append(command)
                recipe.install(self.root / "generation/bin/python", operation, {})
                self.assertEqual([c[4:] for c in calls[:len(recipe.packages)]], [list(g) for g in recipe.packages])
                self.assertIn(recipe.probe, calls[-1][2])

    def test_fresh_core_bootstrap_does_not_require_a_base_wheel_installation(self):
        binding = ModelBinding("kokoro", "kokoro-82m-v1.0", self.root, self.root, "observed:bootstrap")
        recipe = provider_plan(ENGINE_BY_IDENTITY[(binding.provider_id, binding.model_id)], binding, self.root)
        with mock.patch("vox_jot_speech.provider_environment.version", side_effect=lambda name: {"pip": "26.2.1", "setuptools": "84.0.0"}[name]) as version:
            self.assertEqual(recipe.bootstrap, ("pip==26.2.1", "setuptools==84.0.0", "wheel"))
            self.assertEqual([call.args[0] for call in version.call_args_list], ["pip", "setuptools"])

    def test_actual_setup_cancel_drains_child_before_discarding_partial_environment(self):
        marker, errors, roots = self.root / "setup-started", [], []
        env = WorkerHost(RuntimeConfig(self.root, self.root, None))._child_env()
        def build(python):
            roots.append(python.parent.parent)
            self.operation.run([sys.executable, "-c", "from pathlib import Path; import sys,time; Path(sys.argv[1]).touch(); time.sleep(60)", str(marker)], env=env, quiet=True)
        def prepare():
            try: self.prepare(build=build)
            except BaseException as error: errors.append(error)
        thread = threading.Thread(target=prepare); thread.start(); wait_until(marker.exists)
        self.assertIsNone(Claim.try_open(roots[0] / "lease.lock", exclusive=True))
        self.operation.cancelled.set(); thread.join(5)
        self.assertFalse(thread.is_alive()); self.assertIsInstance(errors[0], PreparationCancelled)
        self.assertFalse(self.operation.has_children()); self.assertFalse(roots[0].exists())
        self.assertFalse(self.pointer().exists())

    def host_fixture(self):
        from vox_jot_speech.resources import validate
        from test_resources import controlled_resources
        spec = ENGINE_BY_IDENTITY[("kokoro", "kokoro-82m-v1.0")]
        def install(root, generation):
            for name in spec.layout["required_files"]:
                path = root / spec.layout["checkpoint_dirs"][0] / name
                path.parent.mkdir(parents=True, exist_ok=True); path.write_bytes(b"controlled structure, not weights")
            for name in spec.layout["required_dirs"]:
                path = root / spec.layout["checkpoint_dirs"][0] / name
                path.mkdir(parents=True, exist_ok=True); (path / "fixture").write_bytes(b"controlled")
            return ModelBinding(spec.provider_id, spec.model_id, root, root, generation)
        binding = install(self.root / "old", "observed:old")
        replacement = install(self.root / "new", "observed:new")
        host = WorkerHost(RuntimeConfig(self.root, self.root / "state", None))
        process = mock.Mock(); process.poll.return_value = None; process.stdin = process.stdout = None
        worker = WorkerProcess(process, threading.Lock(), host._worker_key(spec), binding=binding, resources=validate("kokoro", controlled_resources("kokoro")))
        host._workers[worker.engine] = worker
        host._model_states[worker.engine] = ("ready", False, process, binding)
        return host, spec, binding, replacement, worker

    def test_old_ready_worker_can_execute_while_replacement_setup_fails(self):
        host, spec, binding, replacement, worker = self.host_fixture()
        entered, release, errors = threading.Event(), threading.Event(), []
        def setup(*args):
            entered.set(); self.assertTrue(release.wait(5)); raise RuntimeError("replacement dependencies failed")
        def warm():
            try: host.warm_model(spec, replacement)
            except BaseException as error: errors.append(error)
        with mock.patch.object(host, "prepare", side_effect=setup), mock.patch.object(host, "_send", return_value={"ok": True}):
            thread = threading.Thread(target=warm); thread.start(); self.assertTrue(entered.wait(3))
            try:
                self.assertTrue(worker.lock.acquire(blocking=False)); worker.lock.release()
                host._execute_model(spec, binding, "synthesize", {})
                self.assertEqual(host.model_status(spec, binding), ("ready", [], False))
            finally:
                release.set(); thread.join(5)
        self.assertFalse(thread.is_alive()); self.assertRegex(str(errors[0]), "dependencies failed")
        self.assertIs(host._workers[worker.engine], worker); worker.process.terminate.assert_not_called()

    def test_failed_replacement_process_start_preserves_old_worker_and_closes_new_lease(self):
        host, spec, binding, replacement, worker = self.host_fixture()
        environment = ControlledEnvironment("/controlled/python")
        with mock.patch.object(host, "prepare", return_value=environment), mock.patch.object(environment, "spawn", side_effect=OSError("injected process start failure")):
            with self.assertRaisesRegex(OSError, "process start failure"): host.warm_model(spec, replacement)
        self.assertIs(host._workers[worker.engine], worker)
        self.assertEqual(host.model_status(spec, binding), ("ready", [], False))
        worker.process.terminate.assert_not_called(); environment.close.assert_called_once_with()

    def test_failed_worker_drain_keeps_environment_claim_until_exact_reap(self):
        lease = self.prepare()
        host, spec, binding, replacement, worker = self.host_fixture()
        worker.environment = lease
        with mock.patch.object(host, "_terminate_process", side_effect=RuntimeError("worker did not drain")):
            with self.assertRaisesRegex(RuntimeError, "did not drain"): host._drop_worker(worker)
        self.assertIs(worker.environment, lease)
        self.assertIsNone(Claim.try_open(lease.root / "lease.lock", exclusive=True))
        with mock.patch.object(host, "_terminate_process"): host._drop_worker(worker)
        self.assertIsNone(worker.environment)
        exclusive = Claim.try_open(lease.root / "lease.lock", exclusive=True)
        self.assertIsNotNone(exclusive); exclusive.close()

    def test_import_failure_reaps_actual_worker_and_rebuilds_on_explicit_retry(self):
        host, spec, binding, _, worker = self.host_fixture()
        self.store = host.environments
        lease = self.prepare()
        child = lease.spawn([sys.executable, "-c", "import sys,json; sys.stdin.readline(); print(json.dumps({'ok':False,'error':'controlled missing package','error_kind':'environment'}),flush=True); sys.stdin.read()"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        worker = WorkerProcess(child, threading.Lock(), host._worker_key(spec), binding=binding, environment=lease)
        host._workers[worker.engine] = worker
        try:
            with self.assertRaisesRegex(RuntimeError, "missing package"): host.warm_model(spec, binding)
            self.assertTrue(worker.retired); self.assertIsNotNone(child.poll())
            self.assertIn(lease.root, host.environments._invalid)
            # The same store owns invalidation and the next cold retry. No disk
            # mutation or repair subprocess runs on the failed audio response.
            rebuilt = host.environments.prepare(self.recipe, Preparation(), self.build)
            self.addCleanup(rebuilt.close)
            self.assertNotEqual(rebuilt.root, lease.root)
        finally:
            if child.poll() is None: child.kill(); child.wait(timeout=5)
