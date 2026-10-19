# Owned Transformers file ASR

`protocol.json` owns the version, canonical Granite/Cohere IDs, model types,
required tokenizer/processor files and the bounded PCM contract. Model Hub
downloads the canonical snapshots and prepares the versioned environment with
the app-managed Python core. Runtime preparation validates the receipt and
native Transformers imports; inference is a separate readiness gate.

The adapter announces its actual CPU/CUDA/Metal device during authenticated
owned startup. Native admission shares Metal with MLX and keeps CPU independent.
The worker keeps one loaded model with session-local claims, confirmed release,
30-second idle expiry and exact-generation cancellation/reap. A model mutation
holds the native reader/mutation registry before invalidating the cache. No
installed third-party source is rewritten and no healthy foreign listener is
adopted.

Inference receives finite mono 16 kHz float32 PCM. The native Transformers
loaders require local safetensors and disable remote code. Granite uses the owned window projector over the unchanged trained
components and retains its prepared chat prompt, generation policy and
prompt-token offset; Cohere retains
its native English/punctuation controls and full chunk-index reassembly. The
native control prefix retains no-ITN/no-timestamp/no-diarization tokens. A generation limit
without EOS returns a drained blocked result rather than a partial transcript.
Text normalization and Torch JIT protection have shared bundled owners.

`client.py` is a diagnostic consumer of the same owned protocol. It requires
the prepared product environment/core and a canonical local model. Diagnostic
fixtures and warm timings do not establish full benchmark ranks, fresh-host
platform coverage or latest installed-app acceptance.

The file evaluation runner supports `--diagnostic-core-root` for explicit
source diagnostics against a verified core. Its report records that override,
requires a matching environment receipt and remains ineligible for rankings.
The product has no developer-core override; normal preparation uses Model Hub.
Any selected failed/skipped model makes the diagnostic runner exit unsuccessfully.
