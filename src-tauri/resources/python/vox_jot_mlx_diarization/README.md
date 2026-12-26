# Owned MLX diarization

Vox Jot owns the private worker, authenticated parent session, protocol and model
claims for `mlx-sortformer-4spk-v1` and `mlx-sortformer-4spk-v2-1`. The descriptor
is `vox-jot-mlx-diarization/2026.10.13.1`, protocol 1. Model Hub prepares the
app-managed Python core and the pinned MLX speech environment; native execution
resolves snapshots from `models/speech-analysis/<canonical-id>`.

The worker shares actual MLX admission with ASR and MLX TTS. It has its own warm
model slot and process, so model replacement or cancellation cannot evict the
foreground ASR cache. Native admission remains held until the exact interrupted
child is reaped. Normal completion confirms release of the request claim and
keeps at most one cached model for 30 idle seconds. A model switch disposes the
prior unclaimed model; live peer claims prevent replacement. No worker is started
merely because a descriptor or an empty owner exists.

`vox_jot_owned_pcm.py` and native `owned_pcm.rs` own bounded PCM, authentication,
claims, failures and cancellation. Waveform input remains 16 kHz mono float32.
The v1 threshold is 0.5; v2.1 consumes every result of the original five-second
streaming algorithm. Absolute millisecond turns, speaker IDs, optional confidence
and canonical source IDs are retained. Incomplete or invalid output fails without
publishing partial success; cancellation does not replay inference.

Mixed file requests run Torch/CPU ASR or emotion stages in their separate managed
analysis environment and then run Sortformer through this owner. The former
one-shot MLX diarization loader and its runtime-selection/developer-venv fallback
have been removed. Other managed analysis providers still need their own rewrite.

Run 11 in `docs/architecture/staged-rewrite-progress.md` records source tests,
native four-speaker fixtures, exact previous-adapter parity, timing and remaining
acceptance. These diagnostics are not ranked benchmarks or installed-app proof.
