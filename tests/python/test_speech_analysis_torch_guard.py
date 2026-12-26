#!/usr/bin/env python3
"""Regression tests for speech-analysis PyTorch security hardening."""

from __future__ import annotations

import sys
import types
import unittest
from pathlib import Path


def load_guards_module():
    root = Path(__file__).resolve().parents[2]
    sys.path.insert(0, str(root / "src-tauri/resources/python"))
    import vox_jot_torch_guards
    return vox_jot_torch_guards


class TorchJitGuardTests(unittest.TestCase):
    def setUp(self) -> None:
        self.guards = load_guards_module()

    def test_disable_torch_jit_script_fails_closed(self) -> None:
        fake_torch = types.SimpleNamespace(
            jit=types.SimpleNamespace(script=lambda value: value)
        )

        from vox_jot_torch_guards import disable_torch_jit_script
        disable_torch_jit_script(fake_torch)

        self.assertTrue(fake_torch.jit._vox_jot_script_disabled)
        with self.assertRaisesRegex(RuntimeError, "CVE-2025-3000"):
            fake_torch.jit.script(lambda value: value)

    def test_disable_torch_jit_script_is_idempotent(self) -> None:
        fake_torch = types.SimpleNamespace(
            jit=types.SimpleNamespace(script=lambda value: value)
        )

        from vox_jot_torch_guards import disable_torch_jit_script
        disable_torch_jit_script(fake_torch)
        blocked_script = fake_torch.jit.script
        from vox_jot_torch_guards import disable_torch_jit_script
        disable_torch_jit_script(fake_torch)

        self.assertIs(fake_torch.jit.script, blocked_script)

    def test_import_guarded_torch_patches_imported_module(self) -> None:
        fake_torch = types.SimpleNamespace(
            jit=types.SimpleNamespace(script=lambda value: value)
        )
        previous_torch = sys.modules.get("torch")
        sys.modules["torch"] = fake_torch
        try:
            imported_torch = self.guards.import_guarded_torch()
        finally:
            if previous_torch is None:
                sys.modules.pop("torch", None)
            else:
                sys.modules["torch"] = previous_torch

        self.assertIs(imported_torch, fake_torch)
        with self.assertRaisesRegex(RuntimeError, "CVE-2025-3000"):
            imported_torch.jit.script(lambda value: value)


class LightningCheckpointGuardTests(unittest.TestCase):
    def setUp(self) -> None:
        self.guards = load_guards_module()

    @staticmethod
    def make_saving_module() -> tuple[types.SimpleNamespace, type, list[object]]:
        calls: list[object] = []

        def load_state(
            cls: type,
            checkpoint: dict[str, object],
            strict: bool | None = None,
            **kwargs: object,
        ) -> str:
            calls.append((cls, checkpoint, strict, kwargs))
            return "loaded"

        saving = types.SimpleNamespace(
            _load_state=load_state,
            CHECKPOINT_PAST_HPARAMS_KEYS=("hparams", "module_arguments"),
        )

        class FakeModel:
            CHECKPOINT_HYPER_PARAMS_KEY = "hyper_parameters"

        return saving, FakeModel, calls

    def test_untrusted_checkpoint_instantiator_is_blocked(self) -> None:
        saving, model_cls, calls = self.make_saving_module()
        self.guards.harden_lightning_checkpoint_loading(saving)

        with self.assertRaisesRegex(ValueError, "os.system"):
            saving._load_state(
                model_cls,
                {"hyper_parameters": {"_instantiator": "os.system"}},
            )

        self.assertEqual(calls, [])

    def test_non_string_checkpoint_instantiator_is_blocked(self) -> None:
        saving, model_cls, calls = self.make_saving_module()
        self.guards.harden_lightning_checkpoint_loading(saving)

        with self.assertRaisesRegex(ValueError, "Blocked untrusted"):
            saving._load_state(
                model_cls,
                {"hyper_parameters": {"_instantiator": ["os", "system"]}},
            )

        self.assertEqual(calls, [])

    def test_trusted_checkpoint_instantiator_reaches_loader(self) -> None:
        saving, model_cls, calls = self.make_saving_module()
        self.guards.harden_lightning_checkpoint_loading(saving)

        result = saving._load_state(
            model_cls,
            {
                "hyper_parameters": {
                    "_instantiator": "lightning.pytorch.cli.instantiate_module"
                }
            },
            strict=False,
        )

        self.assertEqual(result, "loaded")
        self.assertEqual(len(calls), 1)

    def test_checkpoint_guard_is_idempotent(self) -> None:
        saving, _model_cls, _calls = self.make_saving_module()
        self.guards.harden_lightning_checkpoint_loading(saving)
        guarded = saving._load_state
        self.guards.harden_lightning_checkpoint_loading(saving)

        self.assertIs(saving._load_state, guarded)


if __name__ == "__main__":
    unittest.main()
