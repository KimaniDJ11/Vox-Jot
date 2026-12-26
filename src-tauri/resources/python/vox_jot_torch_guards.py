"""Fail closed before any Vox Jot analysis dependency can enter unsafe Torch JIT."""

from typing import Any

def disable_torch_jit_script(torch_module: Any) -> None:
    """Disable PyTorch's vulnerable JIT script entrypoint in this sidecar.

    GitHub advisory GHSA-rrmf-rvhw-rf47 / CVE-2025-3000 has no patched
    PyTorch release as of the runtime pin used here. Vox Jot does not use
    torch.jit.script, so fail closed if a dependency tries to enter that path.
    """

    jit_module = getattr(torch_module, "jit", None)
    if jit_module is None or getattr(jit_module, "_vox_jot_script_disabled", False):
        return

    def _blocked_torch_jit_script(*_args: Any, **_kwargs: Any) -> None:
        raise RuntimeError(
            "torch.jit.script is disabled in Vox Jot's speech-analysis sidecar "
            "because PyTorch has no patched release for CVE-2025-3000."
        )

    jit_module.script = _blocked_torch_jit_script
    jit_module._vox_jot_script_disabled = True


def import_guarded_torch() -> Any:
    import torch

    disable_torch_jit_script(torch)
    return torch


TRUSTED_LIGHTNING_INSTANTIATORS = frozenset(
    {
        "lightning.pytorch.cli.instantiate_module",
        "pytorch_lightning.cli.instantiate_module",
    }
)


def harden_lightning_checkpoint_loading(saving_module: Any | None = None) -> None:
    """Backport Lightning's checkpoint-instantiator allowlist.

    Retain the checkpoint-instantiator allowlist for GHSA-qqmf-gpg7-g8gw. Owned Pyannote
    and remaining analysis adapters guard the shared loader
    before importing either package and reject checkpoint-controlled imports.
    """

    if saving_module is None:
        import lightning.pytorch.core.saving as saving_module

    original_load_state = saving_module._load_state
    if getattr(original_load_state, "_vox_jot_checkpoint_guarded", False):
        return

    old_hparam_keys = tuple(getattr(saving_module, "CHECKPOINT_PAST_HPARAMS_KEYS", ()))

    def guarded_load_state(
        cls: Any,
        checkpoint: dict[str, Any],
        strict: bool | None = None,
        **cls_kwargs_new: Any,
    ) -> Any:
        checkpoint_keys = (*old_hparam_keys, cls.CHECKPOINT_HYPER_PARAMS_KEY)
        for key in checkpoint_keys:
            loaded = checkpoint.get(key)
            if loaded is None:
                continue
            if not isinstance(loaded, dict):
                loaded = vars(loaded) if hasattr(loaded, "__dict__") else {}
            instantiator = loaded.get("_instantiator")
            if instantiator is not None and (
                not isinstance(instantiator, str)
                or instantiator not in TRUSTED_LIGHTNING_INSTANTIATORS
            ):
                raise ValueError(
                    f"Blocked untrusted Lightning checkpoint instantiator {instantiator!r}"
                )

        explicit_instantiator = cls_kwargs_new.get("_instantiator")
        if explicit_instantiator is not None and (
            not isinstance(explicit_instantiator, str)
            or explicit_instantiator not in TRUSTED_LIGHTNING_INSTANTIATORS
        ):
            raise ValueError(
                "Blocked untrusted explicit Lightning checkpoint instantiator "
                f"{explicit_instantiator!r}"
            )

        return original_load_state(cls, checkpoint, strict=strict, **cls_kwargs_new)

    guarded_load_state._vox_jot_checkpoint_guarded = True
    saving_module._load_state = guarded_load_state
