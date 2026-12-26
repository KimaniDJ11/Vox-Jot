# Vox Jot MLX STT adapter

The app owns this versioned adapter, its private process session and each model
lease. It runs from bundled resources using the app-managed standalone Python
core and a pinned MLX environment in app support. A developer Python install,
fixed port or reachable health endpoint is not a runtime identity.

`models.py` retains the pinned upstream loading algorithms for local, installed
STT models. `voxtral.py` adapts the MIT-licensed decoder from mlx-audio commit
`6b54ec6ecd99d0ad77dfa33dd129707e31bf051c`; its original license is included as
`LICENSE.mlx-audio`. Vox Jot owns stopping configuration instead of modifying a
third-party tokenizer, and passes actual streams to MLX stream APIs. No installed
third-party Python source is rewritten by this adapter.

HTTP and WebSocket requests require the negotiated parent-pipe credentials.
Model preparation precedes inference. The shared owned PCM service owns bounded
claims, confirmed release, a 30-second idle cache and the single execution thread.
The persistent decoder keeps its exact claim until completion or confirmed drain. A failed
decoder drain revokes readiness and ends the process generation. Inference does
not repair missing endpoints, load a model implicitly, or replay failed requests.

`transcription.py` passes the native 16 kHz waveform directly to the pinned
provider instead of writing/reading a temporary WAV. VibeVoice receives its
declared input sampling rate so its existing resampling remains correct. File
jobs explicitly request actual segment/sentence timestamps. Both consumers receive
plain text from the provider's parsed text; incomplete structured output is blocked.
Text-only dictation does not convert or serialize file timestamps. Confidence-only entries never invent timing evidence.

The resolved `vibevoice_asr` architecture uses Vox Jot's complete-frame parser
in place of the upstream prefix parser. It parses once during generation,
preserves the declared timestamp/speaker fields, and rejects incomplete or
trailing frames before output. Ordinary providers retain literal brackets and
braces; transcript punctuation never selects a parsing policy. The installed
upstream class and source files remain unchanged.

The native facade uses the same keyed admission and owned PCM cancellation as
Gemma/Higgs. Foreground and file requests have separate warm model owners under
one shared MLX admission. A file model switch or cancelled file worker cannot
replace the foreground cache. The native file cache has a 30-second idle budget
checked by background maintenance when admission permits; it never blocks
recording to evict a cache. Two STT model slots are the fixed bound. This does
not claim a measured resident-memory budget for every device. An interrupted background/final inference ends/reaps that exact worker before
releasing admission. A stopped bounded partial drains under its existing claim
and suppresses its result, preserving final dictation's warmed model; shutdown or
transport failure still revokes/reaps the exact child. It never adopts a fixed port, silently reloads during inference or
replays an uncertain request. The file diagnostic client shares that protocol.

Other analysis providers, atomic installation/capability authority, audio ownership,
hardware budgets and installed-app acceptance remain tracked in
`docs/architecture/staged-rewrite-progress.md`.
