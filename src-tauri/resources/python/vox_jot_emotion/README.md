# Owned emotion analysis

The app prepares a versioned FunASR CPU environment from its managed Python core through Model Hub. It launches this bundled adapter with a private parent-pipe session, validates its protocol and capabilities, and sends decoded 16 kHz float32 PCM. Inference never downloads a repository, repairs installed packages or writes a temporary WAV.

`emotion2vec-plus-large` is the only accepted model ID. Its installed local snapshot must include `model.pt`, `config.yaml`, `configuration.json` and `tokens.txt`. The pinned FunASR utterance algorithm keeps all eight canonical emotion scores and removes the unknown class. Incomplete, duplicate or non-finite results fail the entire requested analysis; they do not become partial success.

One native CPU admission owner covers file, meeting, watch-folder, Local API and MCP callers. Unrelated ASR/GPU admission remains independent. Model claims are bounded, releases are confirmed, and an idle unclaimed model expires after 30 seconds. Cancellation, shutdown and uncertain transport/inference failures reap this exact owned generation before admission can pass to another request. No interrupted request is replayed automatically.

The shared `vox_jot_torch_guards` module retains the existing fail-closed JIT policy. This adapter uses the pinned package's ordinary model loading and inference APIs; it does not edit third-party source.

Tests cover waveform/score behavior and the authenticated lifecycle. The opt-in Rust acceptance test prepares a fresh managed environment and exercises real scores, warm reuse, queued and active cancellation, restart and concurrent callers. Those diagnostics do not establish full-corpus ranking, installed-app acceptance, other-platform behavior or a strict resident-memory budget.
