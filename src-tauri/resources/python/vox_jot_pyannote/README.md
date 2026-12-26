# Owned local speaker pipelines

`protocol.json` owns Pyannote Community-1, Pyannote 3.1 and Reverb V2 canonical
IDs, complete local components and related Model Hub downloads. The domain
adapter is `vox-jot-pyannote`, protocol 1, version `2026.10.14.1`. Model Hub
prepares its dedicated environment with the verified app-managed Python core.
An incomplete component set never counts as installed or ready.

One authenticated private worker announces its actual CPU/CUDA/MPS device before
loading weights. Metal shares MLX admission; CPU uses independent admission.
Bounded model claims, warm reuse, release/30-second idle expiry, active/cold
cancellation, exact-generation restart and shutdown use the common owners.
No healthy foreign process is adopted and no per-request runtime repair occurs.

Preparation materializes the native pipeline configuration dictionary once in
memory. Canonical segmentation/embedding/PLDA references become complete local
checkpoint/subfolder mappings. Native hyperparameters and algorithms remain
unchanged. Inference receives mono 16 kHz finite float32 PCM, performs no network,
file decoding or model loading, and returns canonical speaker provenance with
turns bounded to the actual audio duration. Provider padding is excluded.
HF credentials/terms apply to gated installation; local inference has no token
requirement. Telemetry is disabled. JIT/Lightning safety guards have a shared
bundled owner; no installed third-party source or model config is rewritten.

`client.py` and the speaker evaluation runner consume the same protocol. Explicit
diagnostic core overrides are recorded and require a matching prepared receipt.
A diagnostic fixture is ineligible for model ranks and does not establish latest
installed-app, full corpus, platform or concurrent recording latency acceptance.
