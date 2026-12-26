# MLX-Audio Model Hub Audit

Audit date: 2026-06-07

Scope: [`Blaizzy/mlx-audio`](https://github.com/Blaizzy/mlx-audio) as a source for Vox Jot speech models and audio-processing features. This audit covers current Vox Jot coverage, stale May 2026 roadmap items, and upstream candidates that should not be exposed until they pass Vox Jot's runtime and benchmark gates.

Primary sources:

- [`Blaizzy/mlx-audio` README](https://github.com/Blaizzy/mlx-audio)
- [`mlx-audio` on PyPI](https://pypi.org/project/mlx-audio/)
- [`mlx-audio` `pyproject.toml`](https://github.com/Blaizzy/mlx-audio/blob/main/pyproject.toml)
- Vox Jot catalogs and adapters in `src-tauri/src/tts/catalog.rs`, `src-tauri/src/managers/model.rs`, `src-tauri/src/speech_analysis.rs`, `src-tauri/resources/python/vox_jot_mlx_tts/`, and the owned ASR/speaker adapters and `src-tauri/src/polyvoice_runtime.rs`

## Current Runtime State

Source update: October 13, 2026. Dictation and MLX speech output now use
Vox Jot-owned, authenticated adapters in `resources/python/vox_jot_mlx/` and
`resources/python/vox_jot_mlx_tts/`, with dedicated supervised processes and
app-managed environments created from the packaged Python core. Both pin
upstream mlx-audio commit `6b54ec6ecd99d0ad77dfa33dd129707e31bf051c`.
The old fixed-port STT server, installed-source patchers and per-chunk TTS CLI
were deleted. TTS retains a prepared model under bounded UUID claims and a
30-second unclaimed idle policy; local codecs and model graphs belong to the
adapter rather than global monkeypatches.

See `docs/architecture/staged-rewrite-progress.md` for measured source/native
fixtures and remaining gates. Parakeet and Voxtral realtime have native STT
fixtures; Kitten micro has canonical model/preset, all eight voices, decodable
WAV, warm reuse and cancellation checks. This does not establish fresh-host
readiness for every other provider, full ranked benchmarks, installed-app
acceptance or external model-drive synchronization. English/Japanese corpus
and voice dependencies, file-analysis workers and other providers remain open.

The original June audit and model candidates below are historical evidence.
They do not override the live AGENTS instructions or current rewrite ledger.

## Historical dictation bridge (2026-07-31; superseded)

These notes record the prior implementation, removed by the October rewrite.

- The pinned runtime revision was unchanged. Vox Jot patched its server in place with a version-checked raw float32 PCM endpoint, avoiding client WAV encoding, multipart parsing, and the first server-side audio decode on the normal MLX STT path. The multipart endpoint remains a compatibility fallback.
- Background warming now calls the sidecar model-load endpoint and waits for weights to finish loading. A running Python server alone is not reported as a warm model.
- MLX model leases are reference-counted across live and file-transcription managers. A model switch releases an unshared prior model before loading the replacement; idle/immediate engine teardown runs outside the paste hot path.
- Persistent decoder-state streaming is enabled only for `mlx-voxtral-mini-4b-realtime`, whose pinned runtime model implements `create_streaming_session`. Models without that API retain the batch final-transcription path and are not described as true streaming.
- Dictation telemetry separates model-ready wait, engine inference, final-text, paste, and total stop-to-paste time. The patched server also reports transport decode, temporary WAV write, model-load, inference, and total server time in debug logs.

## Historical catalog coverage

The following records the June/July catalog assessment. Its status labels do not
establish readiness under the October owned workers or normal installed-app
acceptance. Required provider checks remain open in the rewrite ledger.

| Area                           | Vox Jot status                    | Evidence / notes                                                                                                                                                                                                                |
| ------------------------------ | --------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| MLX TTS runtime                | Implemented                       | `src-tauri/src/tts/catalog.rs` exposes many `engine_family: "mlx_audio"` models and routes synthesis through the owned warm adapter in `src-tauri/resources/python/vox_jot_mlx_tts/`; installed-app acceptance remains pending. |
| Core MLX TTS families          | Implemented                       | Kokoro, Chatterbox, Qwen3 TTS, Dia, CSM, Spark, OuteTTS, Ming Omni Dense, KugelAudio, Bark, Fish Audio S2, LFM Audio, Pocket TTS, VoxCPM2, and Voxtral TTS are cataloged.                                                       |
| May P0/P1 TTS additions        | Implemented                       | LongCat, Soprano, MeloTTS, Higgs Audio v2, MOSS-TTS Nano, Irodori, IndexTTS, OmniVoice, VibeVoice Realtime, Dia 4-bit, CSM 8-bit, Spark 4/6-bit, VoxCPM2 8-bit/bf16, Voxtral 4-bit, and Fish Audio S2 8-bit are cataloged.      |
| Live MLX STT                   | Implemented                       | `src-tauri/src/managers/model.rs` exposes MLX Whisper Large V3 Turbo, Distil-Whisper Large V3, Qwen3 ASR 1.7B, Qwen3 ASR 0.6B, Parakeet v3, Voxtral Mini 3B, Voxtral Mini 4B Realtime, FireRedASR2, and VibeVoice ASR.          |
| File-analysis MLX ASR          | Implemented                       | `src-tauri/src/transcription_resources.rs` and `src-tauri/resources/python/vox_jot_mlx/` now own Qwen, FireRedASR2 and VibeVoice file inference; the old analysis-process loaders are deleted.                                                                                                           |
| MLX Sortformer v2.1            | Implemented and tested            | `src-tauri/src/mlx_diarization_runtime.rs` and `src-tauri/resources/python/vox_jot_mlx_diarization/` own canonical Sortformer v1/v2.1. Real diagnostic fixtures passed; full corpus and installed-app acceptance remain open.                            |
| Qwen3 ForcedAligner            | Not implemented                   | Still analysis/export-only. It needs a dedicated command path that accepts audio plus known text; it must not be added as a normal live STT model.                                                                              |
| TTS streaming                  | Not implemented in the MLX bridge | Upstream supports `--stream`, but Vox Jot's generic bridge passes `stream: False`. This is an optimization project, not a catalog-row change.                                                                                   |
| Speech enhancement via MLX STS | Not implemented                   | Vox Jot already has hot-path RNNoise enhancement in Rust. MLX DeepFilterNet or MossFormer2-SE should start as offline/file processing or benchmark-only work, not as an immediate live dictation replacement.                   |

## Upstream Candidates Since The May Audit

These are net-new or newly actionable upstream items. Do not add visible model hub rows until each row has license review, app-managed download/install behavior, app-path smoke tests, and the relevant full benchmark suite.

| Priority | Candidate                      | Domain                  | Upstream repo / source                                                       | Why it matters                                                                   | Required Vox Jot work                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                   |
| -------- | ------------------------------ | ----------------------- | ---------------------------------------------------------------------------- | -------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| P0       | Nemotron 3.5 ASR streaming     | Live/file STT           | `mlx-community/nemotron-3.5-asr-streaming-0.6b`                              | Lower-latency multilingual streaming ASR across 30+ locales.                     | Added to the STT and File ASR catalogs after `mlx-audio==0.4.4` restored the loader. Full Mini LibriSpeech STT suite passed; file-ASR five-format rerun passed with non-empty output.                                                                                                                                                                                                                                                                                                                                                                   |
| P0       | TTS streaming bridge           | Listen/readback latency | Existing MLX-Audio TTS streaming APIs                                        | Can reduce first-audio latency for Auto-Readback without changing model quality. | Add a separate streaming bridge path and measure first-audio latency, full synthesis latency, cancellation, output-device routing, and fallback to current non-streaming path.                                                                                                                                                                                                                                                                                                                                                                          |
| P1       | KittenTTS 0.8 nano/micro/mini  | Lightweight TTS         | `mlx-community/kitten-tts-*`                                                 | Small English TTS options for low disk/memory installs.                          | Added to the TTS catalog. One-case bridge synthesis passed after `phonemizer-fork` and the app-managed Kitten sine/F0 length patch; full installed-app TTS hard suite is still required.                                                                                                                                                                                                                                                                                                                                                                |
| P1       | Higgs Audio v3                 | TTS / cloning           | `bosonai/higgs-audio-v3-tts-4b`                                              | Newer 4B conversational TTS with broader language coverage than v2.              | Blocked as of 2026-06-07. The upstream repo is public and `mlx-audio` contains a `higgs_audio_v3` module, but the license is research/non-commercial only and Vox Jot's current loader fails the official `higgs_multimodal_qwen3` config before weights load. Do not expose until the loader path is fixed and full app-path TTS/style/clone suites pass. If later exposed for users with their own Boson commercial license, use the `commercial_license_required` BYO-license gate and do not mirror weights unless Vox Jot has distribution rights. |
| P1       | MisoTTS                        | Conversational TTS      | `mlx-community/MisoLabs-MisoTTS-bf16`, `mlx-community/MisoLabs-MisoTTS-8bit` | Sesame-style English conversational speech may overlap with CSM.                 | Added to the TTS catalog. One-case bridge synthesis passed after `mlx-audio==0.4.4` restored Sesame `llama-8B`; full installed-app TTS hard suite is still required.                                                                                                                                                                                                                                                                                                                                                                                    |
| P1       | DeepFilterNet / MossFormer2-SE | Speech enhancement      | `mlx-community/DeepFilterNet-mlx`, `starkdmi/MossFormer2_SE_48K_MLX`         | Potential noise suppression beyond RNNoise for recordings or imports.            | Keep off the live dictation hot path initially. Build an offline enhancement/benchmark command, compare WER/latency against current RNNoise, then decide whether live use is justified.                                                                                                                                                                                                                                                                                                                                                                 |
| P2       | Mega-ASR                       | Routed STT              | `mlx-community/Mega-ASR-8bit`                                                | Routes Qwen3-ASR between clean/base and degraded/LoRA paths.                     | Added to the STT and File ASR catalogs. Full Mini LibriSpeech STT suite passed; file-ASR five-format rerun passed with non-empty output.                                                                                                                                                                                                                                                                                                                                                                                                                |
| P2       | MedASR                         | Specialized STT         | `mlx-community/medasr`                                                       | Medical dictation specialization.                                                | Only expose as a domain-specific Labs model after license review and a medical-term benchmark; do not make it a default dictation model.                                                                                                                                                                                                                                                                                                                                                                                                                |
| P2       | SAM-Audio                      | Source separation       | `mlx-community/sam-audio-large`                                              | Could isolate speech or remove non-speech sounds in imported files.              | Treat as file-processing tooling, not live dictation. Requires separate UI/API and benchmark fixtures.                                                                                                                                                                                                                                                                                                                                                                                                                                                  |

## Shipped May Items That Should Not Be Re-Added

Do not duplicate these rows or provider families. They already exist in the app catalog or analysis path:

- LongCat AudioDiT 1B/3.5B.
- Soprano 80M and 1.1 80M.
- MeloTTS English.
- Qwen3 ASR 0.6B.
- FireRedASR2.
- VibeVoice ASR.
- Sortformer v2.1 MLX.
- Higgs Audio v2 q6/q8.
- MOSS-TTS Nano.
- Irodori TTS.
- IndexTTS 1.5.
- OmniVoice.
- Dia, CSM, Spark, VoxCPM2, Voxtral TTS, and Fish Audio quantized variants already represented in `src-tauri/src/tts/catalog.rs`.

## Known Compatibility Notes

- OuteTTS: keep the Qwen3 `mlx-community/OuteTTS-1.0-0.6B-*` checkpoints out of the catalog until upstream generation emits decodable audio tokens under the app-managed runtime. The catalog uses `mlx-community/Llama-OuteTTS-1.0-1B-4bit`.
- MOSS-TTS 8B / Local Transformer: keep removed from user-facing catalog until the PyPI runtime includes the required loader and a full Vox Jot hard suite passes.
- OmniVoice: keep using `k2-fsa/OmniVoice` unless a full-suite rerun proves the `mlx-community/OmniVoice-bf16` mirror emits non-silent audio with the required tokenizer weights.
- Higgs Audio v3: keep out of the user-facing TTS catalog until the runtime path works. `bosonai/higgs-audio-v3-tts-4b` is not open-source/permissive for default Vox Jot distribution; production, hosted API, revenue-generating, or end-user app use requires a separate Boson commercial license. The app-managed `mlx-audio` venv includes a `higgs_audio_v3` module, but a config-only probe against the official repo fails because `load_model` tries to import `higgs_multimodal_qwen3` instead of remapping it to `higgs_audio_v3`. With `model_type` patched to `higgs_audio_v3`, the loader reaches weight loading, but full 9.3 GB synthesis was intentionally not run because the license and app-path blockers already prevent exposure. If this becomes user-facing for users who bring their own Boson license, add it only behind `LicenseAcknowledgementGate.kind = "commercial_license_required"` and keep weights upstream/user-initiated unless Vox Jot has redistribution rights.
- Sortformer v2.1: current benchmark shows faster latency than v1 but more turn over-segmentation on the single committed fixture. Treat it as tested, not fully characterized for real meetings.
- RNNoise: current live audio enhancement is Rust-side RNNoise. Any MLX enhancement would add model load and inference work to a latency-sensitive path unless it is explicitly cached/backgrounded and benchmarked.

## Owned Runtime Validation Checklist

1. Create a fresh managed environment from the packaged Python core and validate
   the exact pinned imports, managed eSpeak library/data and protocol receipt.
   Do not adopt a PATH Python or edit installed third-party source.
2. Run the native canonical-model fixtures and owned Python behavior tests.
   Verify authenticated session identity, claims, actual voice inventory,
   decodable synthesis, all controls, warm reuse, cancellation/drain, error,
   replacement and idle behavior. Extend real-provider checks to Kokoro,
   Soprano, Qwen3 TTS, Voxtral TTS, LongCat, IndexTTS, OmniVoice and VoxCPM2
   when their canonical artifacts are available; required skips remain open.
3. Run the owned MLX STT fixtures, including Parakeet and Voxtral realtime, after
   changes to their shared preparation/supervision code. Extend to the other
   canonical families and normal microphone/output flows.
4. Verify speech-analysis readiness, cancellation and file-ASR/isolation through
   their real product path. Source or click-only checks are insufficient.
5. Complete signed/notarized installed-app acceptance only when explicitly
   authorized. Catalog selection, voice listing, preset creation and preview,
   keyboard/focus behavior and useful audio are required.
6. For changed rankings, run each full relevant corpus/suite, including TTS ASR
   round-trip scoring. Native fixtures and smoke results do not update ranks.
7. Audit the resolved dependencies and preserve license provenance. The managed
   TTS environment currently reports NLTK `PYSEC-2026-3740`; it has no patched
   release. Record reachability and the remaining dependency gate honestly.

## Implementation Rules For Future Work

- Do not add model rows for upstream-new candidates until the full app path works: download, install, load, generate/transcribe/analyze, error handling, and Testing view status.
- Do not put heavy file-analysis models or speech-to-speech enhancement models on the live dictation path by default.
- Do not present smoke-tested models as ranked Testing view results.
- Use canonical app model IDs and existing provider families where possible; do not duplicate Hugging Face aliases or quantization variants that represent the same capability.
- Keep model artifacts, Hugging Face mirrors, external model-drive copies, manifests, and checksums synchronized in the same work session when a visible model/runtime artifact changes.

## Latency Notes

Documentation and catalog metadata are not hot-path changes. Runtime bumps, streaming changes, live STT models, and audio enhancement changes can affect recording start, stop-to-transcript, or readback latency. Keep model loading cached, downloads outside recording, enhancement benchmarked, and file-analysis work outside the live dictation path unless the user explicitly opts into an experimental mode.
