# Vox Jot Higgs Audio v3 STT adapter

`protocol.json` is the app-bundled versioned contract. Model Hub prepares the
pinned environment from the app-managed owned Python core. Dictation and file
requests share the native resource gate, exact owned process/session and warm
model claims; the shared PCM transport and lifecycle are also used by Gemma.
There is no PATH Python, public health adoption, fixed port, automatic request
replay, checkpoint Python import, temporary audio file or installed source patch.

The STT-only graph derives the encoder/projector/prompt/repetition algorithms from
[Boson AI's Apache-2.0 snapshot](https://huggingface.co/bosonai/higgs-audio-v3-stt/tree/2ffd1aa39f5a1266931e405cba12e404a9f994b2).
It strictly loads the local safetensors into the Whisper encoder and its trained
projector, and maps the trained text tensors into the pinned official Qwen3
model. It omits the two audio-output tensors and training/distributed/custom
sampling code; it never executes code from the downloaded model directory.
The native canonical model ID is `higgs-audio-v3-stt`.

Whisper features, masks, four-second encoder chunks, projector pooling and Qwen
ChatML input order remain intact. Features/masks are equalized and rounded to 16
frames, and the prompt/frontend are prepared once. Dictation disables thinking;
file ASR retains thinking. Both use greedy decoding, a 512-token generation bound
and the publisher's deterministic repetition cleanup. A confirmed context/output
limit reports HTTP 422 without partial text or revoking warm peer claims; it does
not retry or add unapproved extra inference. Full longer-ASR policy and corpus
coverage remain required. PCM is finite float32 at
16 kHz, with the FFT minimum and bounded request size in `protocol.json`.

A failed GPU operation, interrupted dispatch, shutdown or recording preemption
ends the exact owned generation before freeing native admission. Rejected input
preserves peer claims. The worker holds at most 64 claims, expires an unclaimed
model after 30 seconds, and does not evict a live claim for another model.
`client.py` is a diagnostic consumer of this same contract, not another runtime
owner. Readiness/install transactions, full corpus evaluation, hardware budgets,
installed microphone-to-output acceptance and cross-platform execution remain
separate validation requirements.
