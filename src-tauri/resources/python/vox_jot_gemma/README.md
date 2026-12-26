# Owned Gemma audio

Vox Jot starts this versioned adapter using its app-managed Python core and a
prepared dependency environment. Model Hub preparation and the native model
preloader own setup; inference never searches shell Python or adopts a listener.
The adapter is app-bundled source. Its pinned third-party packages retain their
installed license metadata; no installed library file is patched.

The parent supplies one private session credential over stdin. The child binds
a dynamic loopback port and announces its PID, session, protocol and capabilities.
Every identity, model and PCM operation requires both that credential and the
matching session header. The parent supervises and reaps only its private process
group. EOF, failure, cancellation and recording preemption end that generation;
uncertain requests are never replayed automatically.

One event-loop thread loads, executes and disposes one local Gemma model. At most
64 UUID claims can share it. A different backend or model cannot evict a live
claim. Explicit unload releases it before replacement; unclaimed diagnostic
models expire after 30 seconds. Torch uses its exact Gemma processor/model
classes, so the MLX library's processor registration cannot change a later Torch
selection. Both backends retain the original ASR prompt and greedy 512-token
generation policy. Checkpoint Python/remote-code mappings are rejected; Torch
weights load only through safetensors.

The prepared processor accepts 16 kHz float32 PCM directly, avoiding native WAV,
base64/JSON audio encoding, a temporary server file and another file decoder.
The native engine holds the actual Gemma admission lease until the response
completes or the exact child has been reaped. Background requests yield to
recording; unrelated speech resources keep their independent admission.
Dictation, file transcription, reference transcription, Local API and MCP use
that native owner. File ASR retains provider text until its explicit file policy.

`protocol.json` is the authority for the current per-request PCM bound. Gemma's
feature extractors silently truncate at 30 seconds; the owned boundary rejects
longer input with a visible error instead of returning a partial transcript.
Full longer-audio chunking awaits the user's explicit latency decision recorded
in the staged rewrite ledger. Short inference and recording admission gain no
additional network, disk, model-load or database operation.

`client.py` is a diagnostic consumer of this same private worker, backed by the
shared `vox_jot_owned_client` supervisor. The file-ASR diagnostic runner uses a
single warm worker per model and its app-managed environment. It does not supply
a second product runtime or a developer-environment fallback.

See `docs/architecture/staged-rewrite-progress.md`, Run 8, for real-provider
fixtures, timings, checksums, platform/installed-app gaps and the exact next work.

The versioned adapter delegates its HTTP lifecycle, bounded PCM validation, warm claims and diagnostic transport to `vox_jot_owned_pcm.py`, `vox_jot_owned_pcm_client.py` and the native `owned_pcm.rs`. Higgs uses the same execution owner with its own descriptor and resource gate.
