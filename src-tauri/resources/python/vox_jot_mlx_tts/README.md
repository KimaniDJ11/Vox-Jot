# Owned MLX TTS adapter

Protocol 1, adapter `2026.10.23.1`. The native `SidecarManager` prepares a
versioned app-support environment from the packaged Python core. The private
parent pipe establishes credentials before a child can announce its dynamic
loopback port. Native supervision verifies PID, session, protocol, capabilities
and authenticated identity. Public Local API/MCP credentials are separate.

`MlxTtsLease` carries that exact process generation, a bounded UUID model claim
and the existing shared MLX resource admission gate. It retains an atomic native
file lease with the canonical artifact ID, resolved transaction/payload paths
and installed receipt generation. An existing unreceipted installation receives
a stable observed generation until replacement; no receipt is invented on disk.
The acquire acknowledgment must echo that exact binding. Readiness is qualified
by generation and destination, including configured/external store changes. Model preparation, voice
inventory, synthesis and disposal stay on one Python MLX thread. Chunks reuse
one prepared model; an unclaimed model can remain warm for 30 seconds. The app
never adopts an unrelated listener, repairs a protocol per request, or replays
an uncertain synthesis. Native cancellation/error reaps the exact worker before
releasing inference admission. Recording/final inference cancels related MLX
speech and preempts that exact child without a graceful-shutdown delay; unrelated
resources remain independent. Model replacement cannot evict an active peer. Install/remove operations hold
the same destination writer, retire only the matching idle worker graph through
`runtime/model-access`, and close a bounded, revision-qualified reservation on
commit or rollback. Uncertain acknowledgments reap the owned process before
file admission is released. Other models and stores retain independent claims.
An unchanged warm claim/chunk performs no model filesystem validation; validation
runs at cold/different-generation acquisition. The dependency profile lives in
`environment.json` and remains `2026.10.13.1`: bundled control revisions do not
reinstall unchanged packages. Native and diagnostic setup share that profile.

The closed `GenerationOptions` contract retains voice, locale, instruction,
reference audio/transcript, speed, sampler controls and token limit. Audio is
finite, bounded, non-silent PCM16 with valid RIFF framing at creation. Readback,
file synthesis and preset preview all enter the same native chunk operation.
Model Hub prepares actual weights and reads the prepared voice inventory.
Existing catalog inventory helpers and UI configuration are a later boundary.

Dependencies pin upstream mlx-audio commit
`6b54ec6ecd99d0ad77dfa33dd129707e31bf051c`. `generation.py` preserves the prior
Vox Jot reference-conditioning, VoxCPM2 and LFM2 audio algorithms. Owned
`models/llama.py`, `models/qwen3.py` and `models/voxcpm2/{config,minicpm,model}.py`
derive from the matching upstream files at that commit under the included
`LICENSE.mlx-audio`. Their changes attach local codecs and configuration to
model instances instead of altering global upstream classes/functions. Kugel
and Zonos use narrow owned subclasses for local tokenizer/codec preparation.
Kitten uses the pinned upstream length-matching implementation directly.
No installed `site-packages` file is rewritten. Owned setup/execution prevents
automatic bytecode writes into bundled source.

The managed eSpeak library/data come from `espeakng-loader`, not Homebrew or a
manually configured executable. Other provider-specific language/corpus/voice
assets and all normal installed-app acceptance remain required; see the staged
rewrite ledger. The adapter and MIT license ship through the existing Python
resource glob. They are not a new separately hosted runtime archive.

The diagnostic `client.py` and `scripts/run-tts-model-eval.py` use the same owned
protocol and retain the worker across cases. They do not install a developer-only
runtime for the product and do not turn smoke metrics into ranked results.

CPU/HTTP behavior checks:

```sh
<prepared-environment>/bin/python -m unittest discover \
  -s src-tauri/resources/python/vox_jot_mlx_tts/tests -v
```

Explicit native macOS ARM fixture:
`tts::tests::real_owned_mlx_tts_catalog_preset_warm_chunks_and_cancellation`.
It requires the current packaged core and canonical local Kitten assets and
checks real audio, not merely an HTTP response. It is separate from GUI,
microphone, output destination, hardware budget and full benchmark acceptance.
