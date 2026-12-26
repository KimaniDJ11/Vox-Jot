# Model Download and Benchmark Runbook

This is the durable handoff for agents working on Vox Jot model downloads, benchmark rows, and app catalog updates. Keep this file current when a test run changes what the app should expose.

## Current Rules

- Use canonical app model IDs from the catalogs and benchmark result files. Do not add duplicate rows for the same model under alias IDs, old folder names, or near-identical Hugging Face repos.
- Keep Qwen reduced. The app should expose only the active Qwen TTS set, should keep Qwen ASR 1.7B canonicalized as `mlx-qwen3-asr`, and should not re-add removed Qwen CustomVoice/Base duplicates or duplicate Qwen LLM recommendations.
- Download model weights into the app support model stores, not random working directories:
  - TTS MLX: `~/Library/Application Support/com.iriedinamik.voxjot/models/tts/store/MLX`
  - STT MLX: `~/Library/Application Support/com.iriedinamik.voxjot/models/stt/store/MLX`
  - Speech analysis: `~/Library/Application Support/com.iriedinamik.voxjot/models/speech-analysis`
- Use resumable Hugging Face downloads with clear logs and status files. Prefer `scripts/download-untested-tts-models.zsh` for TTS backlog downloads.
- Treat Hugging Face repos/collections, app-support stores, and the external model drive as synchronized artifact mirrors. If a runtime, model, dependency pack, checksum, manifest, or benchmark-backed catalog file changes and that artifact is hosted on Hugging Face, update the Hugging Face copy before ending the session. If the artifact is also present on `/Volumes/Models`, update that copy in the same session.
- After updating a Hugging Face runtime/model artifact, verify the uploaded checksum or manifest by reading it back from Hugging Face. For archives, list or extract-check enough of the uploaded/local artifact to confirm macOS metadata files (`._*`, `__MACOSX`) are absent.
- For external model-drive backups, if the model is already present on the Mac, copy it directly to `/Volumes/Models/VoxJot/app-support/models/...` with macOS filesystem copy (`ditto`) or Finder/Computer Use. Do not use Python download/fill scripts or Hugging Face cache paths for local-to-drive transfers. Copy one model/category at a time and verify matching size plus file count after transfer.
- After updating `/Volumes/Models`, verify source and destination size, source and destination file count, and zero `._*` / `__MACOSX` metadata entries at the destination. Do not mark the drive update complete without those checks.
- Resolve the mounted volume and existing VoxJot mirror before copying. On October 14, 2026 the external APFS volume `AI Storage` (UUID `9EFC9ACE-4316-41C1-8BC9-AAB04CDF48A0`) contains the mirror at `/Volumes/AI Storage/Apps/Models/VoxJot`, a layout already supported by native auto-detection. An absent `/Volumes/Models` alone does not establish that the drive is disconnected. Keep the existing mount name/layout; never create a substitute mount directory. Versioned distributable runtime backups belong under that mirror's `runtime-artifacts`; bundled adapter source backups belong under `source-snapshots`, and do not constitute an installed runtime environment.
- Never delete built-in Apple/system options while pruning local model files.
- If a speech-analysis catalog model is downloaded but cannot run, treat the benchmark row as `failed` / needs-fix and repair the bridge/runtime before keeping it visible as runnable. Do not leave a visible speech-analysis row in a blocked final state.

## Benchmark Rules

- Methodology v2 is defined in `docs/benchmark-methodology-v2.md` and enforced by `benchmarks/methodology-v2.json`; run `bun run eval:methodology:validate` before benchmark work.
- Every new report must declare its methodology version and evidence tier. Never mix legacy, diagnostic, extended, and v2 ranked rows in one rank order.
- Refresh `src/lib/ttsExternalBenchmarkContext.ts` only from an exact Artificial Analysis model-family match; retain the retrieval date, leaderboard kind, source URLs, appearances, and local-runtime caveat. External Elo never changes the local score or rank.
- Ranked performance requires one warm-up, at least three measured runs, p50/p95 latency, speed factor alongside raw RTF, and the required system/model/runtime provenance.
- Ranked Testing view rows must come from the full suite for that tab.
- TTS, TTS Style, and Voice Cloning ranked rows require the full `scripts/run-tts-model-eval.py` hard suite with ASR round-trip scoring enabled. Do not use `--case-limit` or `--no-asr-roundtrip` for ranked rows.
- TTS models must also pass the app create-voice path before being considered usable: select the model through the app catalog, load its voice list, create or preview a draft voice preset, and confirm synthesis uses the app's native provider/model IDs rather than a Hugging Face repo alias. A benchmark-only pass is not enough.
- Live STT ranked rows require the full STT corpus, not a smoke subset.
- File ASR ranked rows require the v2 committed manifest with format coverage plus real long-form meeting, technical, and multilingual recordings. The historical five-format same-sentence set and single-file path are readiness diagnostics only.
- Smoke tests are temporary readiness checks. If a model has only smoke-test coverage, run the full relevant hard suite before adding or updating Testing view metrics.
- A model that completes the full relevant benchmark suite must always be ranked, including specialized or language-specific models. Use notes for corpus/language caveats instead of leaving full-suite results unranked.
- Recompute ranks after inserting full benchmark results. Do not leave notes that contradict the measured score, latency, WER, or pass count.
- The May 20-21, 2026 TTS refresh used the installed macOS app local API endpoint `/v1/tts/synthesize`, which synthesizes inline draft presets through the same canonical provider/model path used by the Listen UI. Use `--use-app-api` with `VOX_JOT_API_TOKEN` in the environment for app-path benchmark updates, with the token copied from the app's Local API settings. Do not pass the token as a command-line argument because it can appear in `ps` output.

### Reader runtime preparation (October 28, 2026)

Reader uses native-owned extraction/alignment profile generations under
`models/reader-runtime/{extract,align}/generations/<uuid>/`. Its normal open,
page and audio-preparation paths install the existing verified Python core and
pinned packages without Homebrew, a developer interpreter or a mutable shared
venv. Failed/cancelled candidates preserve current files; exact imports/versions
and the hashed package report gate activation. Do not patch installed packages.
The alignment recipe supplies Requests explicitly because the pinned aligner
imports it without ensuring it. Reader profiles use patched setuptools 84.1.0;
the upstream core bundle itself remains a separate publication/security gate.
Environment readiness alone does not establish alignment model readiness or
installed-app acceptance. No benchmark rank changes follow from package or
five-format extraction checks. Changed app-support runtime generations need their
applicable model-drive backup; an absent expected volume is an explicit blocker.

### Reader offline alignment model (October 29, 2026)

The Align generation prepares the existing multilingual Whisper base model from
[the publisher repository](https://huggingface.co/Systran/faster-whisper-base),
pinned to `ebe41f70d5b6dfa9166e2c581c45c9c0cfc57b66`. One bundled
`reader-alignment-model.json` supplies native preparation and frontend byte size:
147,884,932 bytes across five original publisher files. The native verified
transaction retains resumable source staging; the runtime receives its own
validated model copy. Do not substitute a raw alias, developer cache or environment
model selection at helper execution. The helper loads local files offline.
Actual spoken-audio alignment is required; a zero process exit or environment
import alone is not a precise-timing success. Failed/partial alignment returns an
explicit retryable fallback while audio remains usable. This diagnostic does not
change any rank or full-suite benchmark metric. The unchanged OpenAI Whisper MIT
attribution remains in the existing notices; publisher README is retained.
The helper loads once per explicit batch and is skipped for all-cached timings;
ordinary per-unit playback does not load this model. Native/installed/device,
shared physical-resource and model-drive acceptance remain separate.

## Known Results To Preserve

- LongCat TTS: 1B 4-bit remains the best balance. 3.5B 4-bit improved WER but is slower. 1B bf16 tested slower than 1B 4-bit and should not become the default.
- Higgs Audio: q8 is the preferred Higgs variant after hard-suite testing. q6 generated audio but had poor ASR round-trip WER, especially on multilingual prompts.
- Higgs Audio v3 STT (`higgs-audio-v3-stt`) now uses the app-bundled owned PCM adapter and app-managed pinned environment, shared with dictation/file callers. The canonical snapshot remains `Higgs/bosonai/higgs-audio-v3-stt`; reviewed weights at `2ffd1aa39f5a1266931e405cba12e404a9f994b2` passed all 29 publisher checksums. Checkpoint Python is not imported or required for readiness. Native warm/cancellation checks and frontend parity are readiness diagnostics, not full-suite rankings or installed-app acceptance. Preserve the distinct dictation (thinking off) and file (thinking on) policies. The external mirror is still unmounted and unverified.
- Higgs Audio v3 TTS 4B: keep blocked and out of the user-facing app catalog. The 2026-06-07 validation of `bosonai/higgs-audio-v3-tts-4b` found a public ungated HF repo at commit `e47035915457a842f97199cf7dc005abe5ad93da` with a 9.3 GB BF16 `model.safetensors`, but its Boson Higgs Audio v3 Research and Non-Commercial License does not permit Vox Jot production/end-user distribution without a separate commercial license. The app-managed `mlx-audio` venv contains a `higgs_audio_v3` module, but the official config `model_type: higgs_multimodal_qwen3` currently fails `mlx_audio.tts.utils.load_model` before weights load; a patched-config probe only reached missing-weight handling. Do not add catalog, download, or ranked Testing rows until the app-path loader is fixed. If the model is later exposed for users who already have a Boson commercial license, use `LicenseAcknowledgementGate.kind = "commercial_license_required"`, mark the license manifest `commercial_status` the same way, avoid Vox Jot-hosted mirroring unless distribution rights are granted, and then run full installed-app hard/style/voice-clone suites.
- VoxCPM2: 8-bit outscored both the older 4-bit and bf16 rows. bf16 is slower and less accurate than 8-bit.
- OuteTTS: the Qwen3 `mlx-community/OuteTTS-1.0-0.6B-*` checkpoints still fail in mlx-audio 0.4.x by reaching DAC decode with no audio token arrays (`[concatenate] No arrays provided`). The catalog uses `mlx-community/Llama-OuteTTS-1.0-1B-4bit` instead; keep the Qwen3 0.6B variants out until upstream generation emits decodable `<|c1_*|>/<|c2_*|>` tokens.
- MOSS-TTS Local Transformer: removed from the user-facing app catalog after full-suite failure. The public `mlx-community/MOSS-TTS-Local-Transformer-MLX-8bit` conversion requires a different `mlx-speech` runtime path and fails in Vox Jot's mlx-audio bridge with incompatible tensor shapes.
- MOSS-TTS 8B: removed from the user-facing app catalog after full-suite failure. Do not re-add without a successful app-path run through the pinned mlx-audio runtime.
- May 21, 2026 installed-app TTS repairs: Kokoro managed `kokoro-82m-v1.0`, XTTS v2, LFM Audio GGUF, VibeVoice, KugelAudio 7B, Voxtral TTS 4B, and OmniVoice were rerun through the notarized `/Applications/Vox Jot.app` local API with full ASR round-trip suites and now have numeric ranked rows. Hard-suite scores: OmniVoice 95.6, Kokoro managed 95.1, VibeVoice 90.9, Voxtral 88.2, LFM 87.0, KugelAudio 76.5, XTTS 60.5. Style-suite scores: LFM 89.2, Kokoro managed 88.6, VibeVoice 87.4, XTTS 85.2, Voxtral 84.4, KugelAudio 79.6, OmniVoice 64.9. Voice-clone repairs: OmniVoice 83.2, XTTS 78.4.
- KugelAudio 7B needs the `Qwen/Qwen2.5-7B` tokenizer sidecar files (`merges.txt`, `tokenizer.json`, `tokenizer_config.json`, `vocab.json`) in the local checkpoint directory. It can use about 17 GB RSS during installed-app synthesis, so run it sequentially and clear resident managed TTS workers before large MLX runs.
- Voxtral TTS 4B should prefer the runnable `MLX/Voxtral-4B-TTS-2603-mlx-bf16` snapshot. The old `MLX/Voxtral-TTS-4B-MLX-6bit` folder was config-only and must not be the first app-path candidate.
- OmniVoice should use the full upstream `k2-fsa/OmniVoice` snapshot. The older `mlx-community/OmniVoice-bf16` mirror was incomplete for app-path synthesis.
- Supertonic 3: ships through the managed Speech runtime with PyPI `supertonic==1.2.1` and the local snapshot at `models/tts/store/supertonic-3`. Keep `auto_download=False`, expose fixed `M1`-`M5`/`F1`-`F5` voices from `voice_styles`, map unsupported locales such as Chinese to Supertonic's `na` language code, and keep it out of voice-clone rankings because it does not support cloning. The public HF snapshot currently contains 10 preset voice-style files, not the larger custom/Voice Builder voice catalog. May 12, 2026 full hard TTS score 98.6, 5/5 cases, p50 1588 ms, p50 RTF 0.143, average WER 0.032. Full TTS Style score 90.3, 6/6 cases, p50 1066 ms, p50 RTF 0.185, average WER 0.0. App-path validation: `/listen/prepare` for `supertonic/supertonic-3` returned ready, `/listen/voices` returned 10 voices, and a create-voice-style preview synthesis with voice `F2` returned a valid 44.1 kHz mono WAV.
- VibeVoice ASR: full 35-clip Live STT suite completed, but results are too slow and inaccurate for low-latency dictation: 0/35 normalized matches, WER 1.871, p50 11005 ms, p50 RTF 4.74. Keep positioned for file transcription experiments.
- GigaAM v3: Russian-only. Rank it because it completed a full 35-case Russian Live STT suite, and keep the language/corpus caveat in the notes. The May 12, 2026 result is 15/35 normalized matches, WER 0.122, p50 97 ms, p50 RTF 0.03.
- File ASR missing rows were closed on May 12, 2026 with the full five-format suite. Granite Speech 4.1 2B and Whisper Diarization completed successfully in lab testing, but they are no longer user-facing catalog entries because they depend on the legacy checkout-local Python sidecar runtime. Keep those results in reports only until a managed runtime ships.
- FireRedASR2 and Qwen ASR 0.6B are real File ASR/STT candidates; keep their IDs and result notes aligned across scripts, sidecar mappings, and Testing view data.
- Sortformer MLX v1/v2.1 are valid speaker-isolation results and remain the only user-facing downloadable speaker-isolation rows. The app now routes them through the managed `mlx-audio` runtime instead of the repo `.venv`.
- DiariZen and NeMo Sortformer are removed from the user-facing app catalog and Testing view. Granite and Cohere Transcribe stay in the user-facing speech-analysis hub and use the bundled owned Transformers ASR adapter and its versioned app-managed environment. PyAnnote Community-1, PyAnnote 3.1 and Reverb V2 use the bundled owned `vox_jot_pyannote` adapter and versioned app-managed environment. Model Hub installs every segmentation/embedding/PLDA component, including Reverb's separate embedding; local inference does not fetch models or require a token. WhisperX uses the bundled `vox_jot_whisperx` ASR/VAD subset (`2026.10.14.2`) and the existing owned speaker worker; Polyvoice uses the pinned native 0.5.2 library and bundled Silero/WeSpeaker assets through `polyvoice_runtime.rs`; its owned pipeline preserves clustering math and adds cancellation boundaries. The old shared analysis Python loader, environment bootstrap, requirements and Polyvoice CLI are deleted. MLX Sortformer remains user-facing and routes through the separate app-managed `mlx-audio` runtime.
- July 5, 2026 security/runtime update: GitHub flagged `transformers==4.53.3` in the managed speech-analysis runtime as vulnerable. The runtime moved to the Transformers 5 line, and NeMo Sortformer stayed excluded because the latest tested `nemo_toolkit[asr]==2.7.3` still requires `transformers~=4.57.0`. WhisperX remains pinned at `whisperx==3.4.2`.
- September 7, 2026 security/runtime update: the managed speech-analysis environment now resolves with `torch==2.13.0`, `torchaudio==2.11.0`, `torchvision==0.28.0`, `torchcodec==0.15.0`, `transformers==5.10.2`, `huggingface-hub==1.5.0`, and `onnx==1.22.0`. Transformers 5.10.0 is the patched floor for GHSA-xrqw-3rrv-vx5w; the runtime marker must change with these pins so existing installations are rebuilt. Keep the `torch.jit.script` guard as defense in depth, and do not re-add NeMo to the visible catalog or shared requirements until it resolves with `transformers>=5.10.0`.
- The same September 7 Python audit still reports GHSA-qqmf-gpg7-g8gw in transitive `lightning==2.6.5` and GHSA-8mgp-746c-j5xp in transitive `nltk==3.10.3`; neither advisory has a released fixed version. `src-tauri/resources/python/vox_jot_torch_guards.py` owns Lightning's checkpoint-instantiator allowlist shared by owned adapters before any Pyannote or WhisperX model load. The current owned WhisperX ASR/VAD subset excludes NLTK and the full WhisperX package; its 115-package profile audit reports no known advisories. The old shared environment is no longer a source execution path. Keep historical audit findings distinct from current profiles, retain the guard tests, and use released patched packages when available.
- May 25, 2026 Creative Audio installed-app suite: `scripts/run-creative-audio-model-eval.ts` drives `/v1/creative-audio/generate` through the installed local API and writes `src/lib/creativeAudioEvaluationResults.ts`. Current ranked Mac app-path rows: Stable Audio 3 Small Music #1 score 99.8, Stable Audio 3 Small SFX #2 score 99.6, AudioLDM 2 Music #3 score 98.7, AudioLDM 2 #4 score 96.8, MusicGen Small #5 score 91.9. ACE-Step, DiffRhythm, YuE, and FIGARO are removed from the production-facing Creative Audio catalog until their macOS app-managed runtime/checkpoint paths validate.
- Story Studio WAV duration uses `hound::WavReader::duration()` as frame count. Do not divide it by channel count; doing so halves stereo Creative Audio durations and causes false benchmark failures.
- June 7, 2026 MLX-Audio net-new model validation: the app-managed `mlx-audio` venv now pins `mlx-audio[server,stt,tts]==0.4.4` with `phonemizer-fork`, `g2p_en`, `misaki[zh]`, and `setuptools<81`. KittenTTS nano/micro/mini passed one-case bridge synthesis after the Kitten sine/F0 length patch. MisoTTS 8-bit/bf16 passed one-case bridge synthesis after the 0.4.4 runtime restored the Sesame `llama-8B` flavor. Mega-ASR 8-bit completed the full 35-clip Mini LibriSpeech Live STT suite with WER 0.044, 30/35 normalized matches, p50 228 ms, p50 RTF 0.10. Nemotron 3.5 ASR completed the same full live STT suite after the 0.4.4 runtime and inline STT server patch with WER 0.041, 31/35 normalized matches, p50 100 ms, p50 RTF 0.04. File ASR five-format rerun through the app-managed MLX runtime completed for Mega-ASR and Nemotron with WER 0.143 and non-empty transcripts on every sample.

- October 13, 2026 staged Gemma source rewrite: live and File ASR now share the authenticated owned `vox_jot_gemma` worker and actual Gemma admission. Its app-managed environment pins `mlx-vlm==0.7.6`, `mlx-audio==0.5.2`, `transformers==5.17.0`, `torch==2.13.0` and their declared requirements. The canonical current MLX checkpoint does not load under the old 0.4.3 adapter; do not restore that pin or patch installed library weights. All three canonical Gemma snapshots passed synthetic native PCM/claim/cancel/restart/shutdown fixtures on Apple Silicon. This is diagnostic source evidence, not a full ranked suite or installed-app/catalog acceptance. The 30-second encoder limit now returns an honest error; longer-audio chunking awaits explicit latency approval. Keep that gate open and do not claim full-file coverage from these fixtures. Matching pinned HF checksums and app-support file counts are in Run 8 of the staged ledger. Run 15 records checksum-verified reconciliation of all three canonical copies on the connected AI Storage mirror; installed-app, full-corpus and latency acceptance remain separate.

## Download Queue Notes

- The TTS backlog queue should avoid duplicate Qwen downloads and should use `exit_code` or another non-reserved shell variable name; `status` is read-only in zsh.
- Record each model start, finish, failure, repo, local directory, and timestamp.
- When a queued download finishes, immediately run the full relevant benchmark, update `src/lib/*EvaluationResults.ts`, and update app catalog availability if the model fails.
- The May 12, 2026 TTS backlog is fully downloaded. Do not rerun the old queue as if MOSS 8B is merely pending; it is downloaded but removed from the app catalog because runtime/bridge behavior is blocked. OmniVoice should use the `k2-fsa/OmniVoice` snapshot, not the incomplete `mlx-community/OmniVoice-bf16` mirror.

## Main App Feedback Loop

After every benchmark/download session, update all applicable places:

- Rust app catalog and availability gates in `src-tauri/src/tts/catalog.rs` or the matching STT/speech-analysis catalog.
- Benchmark runner model specs under `scripts/`.
- Testing view data in `src/lib/*EvaluationResults.ts`.
- Creative Audio benchmark rows in `src/lib/creativeAudioEvaluationResults.ts`.
- Planning docs such as `docs/mlx-audio-model-hub-audit.md`.
- This runbook and `AGENTS.md` when a new rule or failure mode should guide future agents.

Model catalog changes are not on the recording hot path. Selecting, loading, or retrying large models can be hot-path for dictation, so keep heavyweight or experimental models out of live dictation defaults unless the user explicitly accepts the latency tradeoff.

- October 13, 2026 staged MLX file ASR rewrite: all six canonical File ASR IDs
  use the owned warm native MLX resource instead of the one-shot analysis
  loader. The versioned adapter `2026.10.13.2` preserves the pinned upstream
  STT algorithms, passes the native waveform without temporary WAV I/O and
  returns actual segment/sentence timestamps only when requested. VibeVoice
  requires `Jinja2==3.1.6` in the app-managed STT requirements and its actual
  16 kHz input sampling rate; do not fix missing templates with manual pip or
  an external venv. Structured provider text must become plain text, and
  incomplete structured output must fail honestly. Native synthetic fixture
  evidence covers all six providers plus Parakeet/Voxtral ownership; it is not
  a full ranked corpus or installed-app/GUI acceptance. Five missing snapshots
  were downloaded to canonical app-support paths at pinned HF revisions, with
  matching checksums/counts and no macOS metadata; see Run 10 of the staged
  ledger. The external model drive is still unmounted. Benchmark rankings
  remain based on their prior full-suite results.

- October 13, 2026 staged Sortformer rewrite: the two canonical MLX diarization
  IDs use `vox-jot-mlx-diarization/2026.10.13.1` with the same app-managed MLX
  environment and cached MLX admission as ASR/TTS, and an independent warm model
  slot. All PCM and speaker provenance are authenticated and bounded; cancelled
  or uncertain requests reap their exact child before releasing admission.
  Normal completion releases its claim and leaves one model cached for 30 idle
  seconds. Mixed ASR/emotion requests must use their managed analysis environment,
  rather than loading Torch/FunASR in the MLX-only environment. The former
  one-shot Sortformer loader is deleted; speaker diagnostics use the owned client
  and prepared app-managed paths. V1's threshold and v2.1's five-second streaming
  algorithm retain all absolute turns. Both native four-speaker fixtures and
  exact previous-adapter parity pass; this is diagnostic evidence, not a new
  ranked suite or installed-app acceptance. No model weights, hosted core
  bundles, checksum/index or ranked rows changed; the drive remains unmounted.

- October 14 staged rewrite: `emotion2vec-plus-large` uses the bundled `vox_jot_emotion` PCM adapter, a private owned CPU worker and a versioned app-managed environment. Model Hub prepares it separately from the remaining ASR/diarization environment; `tokens.txt` is a required installation file. The former one-shot emotion implementation and CLI option are removed. JIT protection has one shared source in `vox_jot_torch_guards.py`. Warm real-provider scores and cancellation diagnostics are readiness evidence, not full-suite rankings or installed-app acceptance.

- October 14 owned Transformers ASR rewrite: `granite-speech-4-1-2b` and `cohere-transcribe-03-2026` use `vox_jot_transformers_asr` and the minimal managed `transformers-asr-runtime/<adapter-version>/environment`. The bundled descriptor owns canonical model types, required processor/tokenizer files, and safetensor shard requirements. Native Transformers loaders use local files only, safetensors and `trust_remote_code=False`; do not reintroduce one-shot ASR loaders or pipeline/TorchCodec monkeypatching. Keep TorchAudio for Granite's feature extractor even though input decoding is owned raw PCM. The worker reports its actual execution device during authenticated startup: Metal shares MLX admission, while CPU remains independent. Cached model generations end before installation/removal under the same atomic reader/mutation registry used by File ASR. Gated Hub credentials are for downloads; an installed local Cohere snapshot needs no inference token. The five-format file diagnostic calls the same owned client; it is still not a ranked full-corpus benchmark or installed-app acceptance.

- October 14 owned WhisperX rewrite: `whisper-diarization` is a complete combined
  canonical install: CTranslate2 ASR files plus `speaker/config.yaml` and its
  Pyannote 3.1 segmentation/embedding components. Model Hub uses the existing HF
  token flow for these gated downloads and prepares both owned environments;
  installed local inference needs no token or network. Selecting WhisperX as
  Speaker Isolation runs its local speaker components through the owned Pyannote
  worker and retains canonical WhisperX provenance; `no_speaker_labels` does no
  speaker work. Actual execution is CTranslate2 CPU/CUDA, with MPS speaker work
  sharing the existing MLX admission. No implicit diarizer or forced word
  alignment is added. Native descriptors advertise segment timing and honest
  credential/code-trust flags, and no longer advertise unsupported word timing.
  The bundled pinned WhisperX 3.4.2 ASR/VAD subset preserves 16 unchanged
  algorithm ASTs; three functions adapt local input/dispatch/construction.
  It ships the 17,719,103-byte VAD and 4,271-byte mel-filter assets with digests
  and retained BSD attribution, without the unused NLTK/alignment dependency.
  All 115 resolved profile packages pass the advisory check. The per-file legacy
  loader/auth/remote-fallback helpers are deleted; ASR/speaker diagnostics use
  the negotiated clients. Five-format ASR and the single four-speaker fixture
  are diagnostic/rank-ineligible; no Testing ranks changed. The 3 GB ASR copy
  was verified on AI Storage at run admission, then the volume became unmounted.
  Newly prepared speaker files and current adapter backups still need mirror
  reconciliation. See Run 17 for source/native evidence and all remaining gates.

- October 14, 2026 native Polyvoice slice: the normal File/Meeting/watch/History/API
  speaker stage now uses `vox-jot-polyvoice-native/2026.10.14.1`. In-process typed
  calls use the exact pinned Polyvoice 0.5.2 VAD, feature and embedding algorithms;
  Vox Jot owns its cancellation-aware offline/centroid clustering pipeline. One
  admitted CPU request and one embedding session replace four redundant pool
  copies. Warm state expires after 30 idle seconds; cancellation checks surround
  native frames and embedding calls and occur inside clustering scans. Quit
  drains active work and model destruction before returning. Bundled model
  identity is authoritative in `src-tauri/src/polyvoice_models.rs`; packaging
  verifies all bytes/digests outside inference, and a missing/truncated bundle
  reports blocked. The obsolete CLI, its duplicate license, one-shot analysis
  loader and external-Python environment bootstrap/requirements are removed.
  DiariZen has no catalog/selection/caller and its orphan loader/engine enum is
  removed; intentional speaker choices remain. Diagnostics use the real native
  owner with Cargo build/direct execution and managed-profile receipts for other
  families; prepared files are distinct from inference. No developer `.venv`
  or PATH Polyvoice probe remains in these two diagnostic entry points.
  Real 23.29-second fixture output exactly matches the former CLI's eight turns.
  Release warm p50 was 154.647 ms (three runs), first call 238.123 ms; the old
  CLI's four process/load/infer calls were 247.339–290.367 ms. This is source
  readiness/timing evidence, not a ranked full corpus or installed-app speedup.
  The 41-file Whisper payload and bundled Python backup were reconciled on the
  reconnected AI Storage mirror with complete hashes/counts/logical sizes and
  no macOS metadata. Both unchanged Polyvoice model files match their existing
  mirror (28,861,651 bytes); WeSpeaker matches pinned HF revision
  `ff1ac5bca8ef11e90662b879aa923979e0bd277b`, and Silero's public source digest
  matches. No hosted model/core artifact changed or required publication.
  Final source backup, checks and remaining native/platform/latency acceptance
  are recorded in Run 18 of `docs/architecture/staged-rewrite-progress.md`.

### Shared installation boundary (October 17, 2026 source checkpoint)

- Hugging Face snapshots use one immutable revision and verify each LFS SHA-256 or Git blob object. Archive callers use `artifact_download/archive.rs`; `artifact_install.rs` owns the per-destination OS reservation, staged requirements/permissions, receipt, activation and recovery. TTS, creative archives, OCR runtime and the pinned local llama.cpp runtime use that same owner. Keep cache/partial files outside the activated generation and do not reintroduce per-feature extraction or post-activation compatibility deletion.
- Ordinary model archives remain regular-file-only. Both model and runtime archive ingestion exclude AppleDouble/`__MACOSX` entries after path validation and count their decompression against the expansion budget. Metadata paths cannot conceal traversal, links or special files. Relocatable runtime archives explicitly admit confined relative links after all ordinary writes; reject link traversal, escapes, cycles, dangling targets and special files, and revalidate before commit. Preserve the publisher's internal Python/dylib layout. Do not materialize interpreter aliases into guessed locations.
- Existing OCR ingestion excludes AppleDouble/`__MACOSX` entries from the activated payload. A verified read of the current 539,872,416-byte macOS OCR archive at HF revision `4922da4937e785567c3d0a083d047c16ab71fa31` found 44,888 metadata entries among 89,776 total entries. Runtime ingestion leaves them out; the public artifact still needs a clean versioned rebuild/publication and mirror verification as part of Stage 4's canonical manifest work. No hosted archive/checksum changed at this checkpoint; source fixture success is not proof that the public artifact is metadata-free.
- Refine GGUF downloads and Ollama HF imports now use `refine_models/gguf.rs` and the same immutable HF plan/receipt transaction. Resolve one publisher revision, verify every chosen file's full digest and length, validate GGUF headers before activation, and retain the previous payload on transfer/format/cancellation failure. Do not restore mutable `resolve/main`, HEAD/size-only trust, staging-directory guesses or success from an unverifiable nonempty file. A valid header is not proof that an arbitrary custom tensor graph loads; full readiness/rollback after graph-load failure remains a separate required Stage 4 boundary.
- GGUF source paths retain the exact pinned publisher URL. The activated layout uses the basename(s) under `<llm-root>/gguf/<SHA256-of-exact-logical-model-id>`; nested publisher directories do not become unbounded discovery depth. Require every numbered shard and expose only the first shard as the model entrypoint. Reject hidden model filenames before publisher IO, since they cannot be exposed by normal local discovery. Model IDs never become filesystem path components. Preserve intentional user-provided legacy/external files, while preferring the managed namespace for duplicate known canonical IDs. Ollama's verified HF import cache lives in app support at `llm/.refine-imports/<SHA256-of-exact-model-id>`, independent of a drive being connected; its temporary quoted Modelfile is outside the immutable payload and scoped to the real import child.
- Refine install/delete and standalone Ollama pulls share the scoped `refine` job registry. Native admission precedes a cancellable preparing event. Keep cancellation pending through actual native drain, including model loading, and check it again before settings commit. Claim selection intent before preparation so an older completed download cannot override a newer user selection. A completed transfer is distinct from provider import/selection; do not release a locally owned UI operation on an intermediate transfer event. Custom imports expose the same visible keyboard-accessible progress/cancel and retryable failures as catalog downloads.
- Ollama pull transport uses the documented `model` request field and a bounded incremental NDJSON decoder, including records split inside UTF-8. Only an explicit provider `status: success` confirms transfer; empty/truncated/unconfirmed EOF fails. Cancellation wakes stalled headers/body reads. The internal `selection_pending` event distinguishes standalone transfer completion from Refine's remaining selection step. This is separate from supervised local worker readiness and actual Ollama create/pull acceptance.
- The source diagnostic `verified_gguf_installation_loads_and_returns_real_chat_text` installs the 105,454,432-byte `SmolLM2-135M-Instruct-Q4_K_M.gguf` at upstream revision `09816acd5d99df7be770d85ea30822623dab342c` (SHA-256 `2e8040ceae7815abe0dcb3540b9995eaa1fa0d2ca9e797d0a635ae4433c68c2d`) into a disposable managed-layout fixture, runs the pinned native llama.cpp runtime and reaps its exact child. It confirms loading/nonempty chat and rejection of a replaced file's stale warm identity. This is a source readiness diagnostic, not an installed catalog selection, instruction-following/quality benchmark or ranked result. All fixture payloads are removed. No hosted artifact, app-support model store, mirror copy, manifest/checksum or Testing rank changed in this run; the ledger records remaining native/platform/resource/latency acceptance.
- Direct source fixtures installed and executed the pinned llama.cpp binary, bundled Speech interpreter and published managed OCR Python. OCR imported its actual Torch/Transformers modules after relocation; this is runtime readiness evidence, not an OCR-model benchmark, catalog/preset path, installed-app test or cross-platform result. Keep those acceptance gates separate.
- OCR model download, explicit runtime setup and folder import use the same scoped job identity during runtime preparation. Cancel acknowledgment means requested; keep status pending through native drain. Runtime preparation precedes model replacement. The October 18 Run 30 boundary below replaces the former folder-link/copy writer and reconciles OCR model readers; canonical cross-domain manifests, graph readiness and physical resource acceptance remain unfinished.

### STT installation and cancellation (October 17, Run 29)

- `ModelManager::catalog` supplies the installation recipe; `model/installation.rs` delegates immutable HF files/snapshots and archives to the shared transfer and receipt transaction. Plain Whisper payloads and their receipt activate together under `<stt-root>/whisper/<SHA256-of-exact-canonical-ID>/<catalog-filename>`. Preserve intentional unmanaged local/external imports as inputs; do not add another writer or copy assets from developer folders at startup. Native model metadata keeps its ordinary filename. The visible `whisper/` namespace is discoverable by the existing external inventory/Finder path. The regression runner resolves the same canonical/custom/import catalog and shared paths instead of maintaining its own table or guessed filenames. The obsolete guessed `partial_size` contract is removed.
- STT install/delete use the shared `stt` job reservation. A cancellation acknowledgment signals the worker; busy state ends after actual transfer/extraction/validation drain. Every shared HF/archive blocking preparation worker retains its registered job lifetime, including a queued worker or an abandoned awaiting request; an abandoned owner signals cancellation but cannot admit a duplicate until the worker releases it. Unrelated model jobs remain independent. Completion is emitted after the installed path/status cache is refreshed. Sealing closes cancellation before result publication; an accepted cancellation suppresses subsequent automatic selection even if activation committed. A delete reservation conflicts with installation without masquerading as a cancellable download. Onboarding invalidates its selection intent as soon as cancellation is requested; a model retained after late success needs explicit Continue. Publisher/digest, required-layout and cancellation failures preserve the prior activated payload. Full tensor-graph readiness, model reader/generation leases, resource budgets and rollback after graph-load failure remain required Stage 4 work; header/required-file validation is not that evidence.
- Status filesystem inspection occurs outside the native model metadata lock and uses mutation revisions. `get_model_path` reads the cached path with its existing lock; it performs no filesystem lookup and can return a prior complete generation while replacement preparation runs. Browser polling uses private store generations, so merely starting a poll does not rerender its subscribers. Keep install progress/cancellation and inline/native confirmations visible and keyboard accessible, including extraction and onboarding.
- `FileDownloadOptions::authorization` is origin-bound. HF snapshot/file, archive and Demucs callers all use the shared rule; a verified publisher override does not carry a Hub read token to another origin or port. Do not restore raw unscoped bearer strings or per-caller host guesses.
- A real source diagnostic used the native catalog's `tiny` entry, verified its 77,691,713-byte GGML file at upstream revision `5359861c739e955e79d9a303bcbc70fb988958b1` (SHA-256 `be07e048e1e599ad46341c8d2a135645097a538221678b7acdd1b1919c6e1b21`), then loaded it through the locked `transcribe-rs` 0.3.12 native CPU adapter and transcribed a public corpus clip during a second actual transfer. This is source execution/concurrency evidence, not ranked accuracy, installed-app acceptance or proof of unchanged physical dictation latency.
- The same installer/native-loader diagnostic used canonical `moonshine-tiny-streaming-en` at owned HF revision `c5b7a9c6c9d4016fe466cf44465cc9f15ba80863`, archive SHA-256 `1ccd0e672a664acd268b100342c997bc680de71354474a489fe6ebf28a770760`. The archive is 87,679,651 bytes with eight AppleDouble entries among sixteen entries. The activated seven-file payload is 118,014,636 bytes, with no OS metadata. The native catalog's installed-size estimate is corrected from 31 to 113 MiB using that receipt. A clean versioned hosted archive and external mirror are still required; other STT archives have not been declared metadata-free. The existing OCR clean-publication gate also remains. These checks do not authorize artifact uploads.
- Both diagnostics use disposable model stores, close native engines and remove the owned fixtures; no application model store or installed app is changed. The dedicated inspection archive is removed after recording its manifest/counts. Preserve full-suite Testing results/ranks; these diagnostics supply no replacement leaderboard metrics. Final evidence, scoped source preservation, latency samples, dependency failures and the exact next action are in Run 29 of `docs/architecture/staged-rewrite-progress.md`.

### OCR folder snapshots and model ownership (October 18, Run 30)

- A chosen folder is copied into the shared staged transaction and activated atomically with its receipt. Never delete the current model before copy/validation, retain a live external symlink as the installation, or revive the removed developer-folder startup migration. A replacement needs the visible inline confirmation and native `replace_existing` argument; an unconfirmed replacement fails before copying. Retrying an import retains its chosen source and replacement intent. Copying, hashing, validation and cancellation drain run in background preparation; successful import does not automatically select the model.
- Publisher receipts retain immutable revision/digest provenance. User-folder receipts instead record `local_import` with the canonical source directory and each materialized file's SHA-256/length; never imply that a local digest authenticates a publisher. Exactly one origin is valid. Exclude hidden/cache/macOS metadata. Materialize ordinary confined file links and normal immutable HF snapshot-to-blob links, while rejecting directory links, escapes, cycles, special files, case/portable-name collisions, changing sources and staging tampering. Validate the full staged membership and bytes before commit. The selected source is untouched.
- OCR download, import and removal share the same scoped model job and destination transaction. Stage a replacement while the prior model remains usable. Immediately before commit, close new reads, reject existing active readers with a retryable error and release only the same model's idle worker. Failed busy admission must not flush a warm worker or disturb unrelated models. Failed precommit admission restores only the still-current epoch; a concurrent selection cannot reopen a stale route. Partial removal reports failure and invalidates readers instead of claiming success.
- Capture obtains a read lease using the existing route-cache lock. Neural warm identity includes catalog ID, resolved model root and epoch; the exact child retains its lease through reap. Queued stale probes cannot cancel a newer eligible capture. Model preparation and selection refresh disk metadata outside capture; no new filesystem lookup, network call, model load, blocking lock or wait is inserted into route admission. The cache-only timing diagnostic is separate from physical screen/dictation/overlay budgets.
- Required-file, config/index/safetensors-layout and traineddata checks reject structurally invalid staging. They do not prove that every tensor graph loads or that a model is ready on the user's hardware. A separate opt-in source diagnostic copied a real 4,113,088-byte English traineddata file into a disposable managed layout and ran the native Tesseract backend against synthetic glyphs. Its pre-existing diagnostic helper is not app-managed binary delivery proof; nonempty misread text is not an accuracy success, full benchmark or installed-app acceptance. No Testing rank is changed.
- No hosted runtime/model payload, checksum, manifest or external copy changed in Run 30. Clean versioned OCR/Moonshine publication and mirror verification remain required; the configured AI Storage UUID was unavailable at final verification. Source/browsers, native unit/process tests, real helper execution, platform acceptance and measured latency are recorded separately in Run 30 of the rewrite ledger. Keep the five-hour continuation active while independent implementation remains.

### Native catalog control contract (October 18, Run 31)

- Frontend model catalogs use Rust/Specta types and `commands.getModelPlatformOverview`; the JSON-string command and handwritten parallel DTO graph are removed. Keep all callers on that generated contract. The authenticated public HTTP overview already calls the same typed native builder.
- Canonical managed/MLX definitions explicitly declare their `ControlProfile`. `tts/controls.rs` owns displayed bounds/defaults, groups and supported control IDs. Known canonical provider/model pairs use that declaration even when a runtime is running; unknown runtime models must supply explicit controls. Do not infer support from labels, descriptions, model-name fragments or an empty native list. Listen renders only native declarations, retaining their order/reference and keyboard/preview flow.
- `bun run bindings:generate` also generates `test-data/contracts/tts-controls.json` from the same native policies and actual MLX request builder. Its freshness test is required. UI control metadata uses decimal-preserving float64 bounds/defaults independently of float32 inference settings; binary float32 range steps caused keyboard changes such as `0.550000004470348` instead of `0.55`. Do not reintroduce lossy metadata casts.
- Native request tests change every advertised MLX control and inspect its actual wire argument. Python checks exercise the real owned option/filter/steering functions and managed Speech mappings. The Exaggeration slider's flat value now reaches MLX Chatterbox; prepared policy prevents adding that argument to unrelated models. Argument routing is source evidence, not synthesized quality or hardware readiness.
- `python3 scripts/refresh-tts-control-sources.py` refreshes generated primary-source signature evidence at the exact MLX Git revision in the adapter requirements, plus owned graph source hashes. It downloads only Python source for test evidence, never models, runtimes or app installs. Native fixture and Python tests must remain aligned after dependency/adapter changes. Signature evidence must not be presented as real provider synthesis or ranked benchmark results.
- Pinned-source checks removed declarations for arguments that the adapter discarded: unsupported MLX sampling fields and instruction prompts on Higgs Audio v2, MOSS, Irodori and VibeVoice. Those models' working synthesis/cloning paths, IDs, artifacts, languages, licenses and built-in/system options are retained. Chatterbox Turbo's native Temperature minimum is corrected to its existing provider contract, 0.1. No benchmark row/rank is changed.
- Cross-domain installation/readiness, selected-versus-active identity, physical budgets, actual catalog voice/preset/decodable provider acceptance and installed-platform validation remain open Stage 4/6 gates. This control-contract replacement does not turn an installed file or accepted argument into a ready model. No hosted model/runtime payload, checksum/index or external mirror copy changed in this slice.

### Canonical TTS installation identity (October 22, Run 44)

- Native `tts/catalog.rs` definitions own the installable provider/model pairs. The same recipe enum dispatches installation and removal. Generate `src/lib/ttsInstallations.generated.json` with `bun run bindings:generate`; its native freshness test is required. The generated identity map is consumed by the frontend, not just tests. The 67 recipes are installation declarations, not 67 fresh real-model readiness or benchmark results.
- Preserve provider identity even when model names match. Managed Chatterbox and MLX Chatterbox both use `chatterbox`; never choose a recipe, delete files, prune presets or correlate progress by that bare model ID. IPC uses `installTtsModel(providerId, modelId)` and `removeTtsModel(providerId, modelId)`. Source URLs are provenance/license links and never choose an installer.
- The authenticated `/v1/models/tts/download` body now requires `provider_id` and `model_id`; `repo_id` and unknown fields are rejected. Its response includes the native `artifact_id`. Cancellation uses domain `tts` and that exact identity, also emitted in the generated `ArtifactProgress` contract. UI, selection and public API use the same registered installation owner. A dropped waiter requests cancellation; actual preparation workers retain admission through drain. Nested transfer completion and recoverable mirror failures are not terminal installation outcomes. Only the owner seals and publishes complete/cancelled/failed; accepted cancellation suppresses selection even if a complete payload was already activated.
- The remote collection/cache/augmenter, repository-name capability guesses, generic HF writer and its obsolete RPC/event/storage routing are removed. Working native/system choices and explicitly configured speech APIs remain. A collection entry or repository label cannot grant an adapter, supported controls or readiness. Old unrelated cached files are not automatically deleted.
- Catalog metadata, platform/runtime requirements, tensor-graph readiness, canonical reader leases and actual catalog -> voices -> preset -> decodable provider acceptance still need their remaining Stage 4/6 work. Managed Speech's Python metadata and the native definitions still need consolidation. No hosted model/runtime payload, digest, checksum index, full-suite benchmark/rank or external mirror copy changed in this source slice.

### Model storage initialization and explicit store paths (October 22, Run 45)

- App startup creates the declared model directories only. It must not enumerate arbitrary legacy assets, copy developer model/cache folders, move old root files into STT, or adopt partial files without the canonical installer's staging, validation and receipt. `TtsManager::new` is an in-memory constructor. The legacy TTS migration module, recursive copy helper and storage initializer's STT/Qwen/LFM/VibeVoice/Tool/creative-audio migration writers are deleted. Existing files and retired caches are left in place; no cleanup or automatic replay is implied.
- Native managed Speech/MLX discovery and installation and construction of the owned Speech command use `settings::resolve_tts_model_store_dir`. Blank/absent selects the app-support default lazily; every nonblank explicitly configured path, including a prior developer-folder location, is honored consistently. Do not silently replace a chosen path or add a second path rule to the runtime command. A missing chosen folder remains the chosen destination for the normal app-managed install/error flow.
- Actual temporary-filesystem checks cover repeated initialization, preservation of existing managed/developer/unknown files, a blocking file, honest retryable errors and explicit conflict recovery. Native store resolution is in memory under concurrent directory I/O. These are source/native filesystem diagnostics, not installed app startup, provider graph loading or complete dictation latency evidence.
- This removes the mapped startup writers and duplicate path policy. It does not complete the native/Python managed manifest, graph readiness, already-running process store-generation reconciliation, external/unmanaged removal, or catalog -> voices -> preset -> decodable synthesis acceptance. Continue those boundaries through their production owners; do not revive automatic developer-folder migration to make a test pass. No hosted model/runtime artifact, checksum/index, external mirror or full-suite Testing rank changed.

### October 23, 2026: managed Speech manifest and bundled adapter boundary

The seven managed Speech models now use native `MANAGED_RUNTIME_MODEL_DEFINITIONS` for identity, metadata, languages, controls and explicit inference layouts. `bun run bindings:generate` writes `src-tauri/resources/python/vox_jot_speech/models.generated.json`, the executing adapter's production input. Discovery, staged validation and worker checkpoint selection consume the same layout contract. A nonempty folder, dependency import, selection or voice listing cannot establish executable readiness; the matching owned worker must acknowledge an actual load/warm or synthesis operation. Native metadata is retained when merging observations, which must match both the canonical provider/model pair and resolved payload path.

The separately versioned adapter (`2026.10.23.1`) is bundled with the app and runs as `vox_jot_speech.app` using the verified app-managed Python core. Its worker is `vox_jot_speech.engine_worker`. The old source `speech-runtime/runtime/` package is removed. Existing published core `2026.10.12.1` bytes, checksums, index and protocol remain immutable; their archived model code is not the module the app executes. The builder reuses the exact publisher-pinned core instead of rebuilding that revision with changed app metadata. New unpublished core versions must omit the managed adapter. Core dependency updates still require a new core revision, artifact validation and synchronized hosted/mirror publication.

Model Hub/Listen read cached authenticated worker observations and request deduplicated background refreshes, including when STT uses MLX. A native invalidation event refreshes the visible catalog after observations change. Catalog reads do not start an unused Speech service, wait for its preparation lock, import provider dependencies or await its HTTP response. The app's native settings remain the catalog selection authority. Warm preparation and worker checkpoint lookup reuse derived paths; explicit inventory and installation invalidate/refresh them. These caches are not installation receipts or payload generation leases.

Native managed-model selection explicitly prepares the matching worker before settings commit; a failed load leaves the previous selection intact. The retired Python selection file/module and `/listen/selection` endpoint, native synchronization command helper and unused request operation are removed together. Speech requests carry explicit model/profile identities and cannot inherit a stale runtime profile. Existing runtime selection files are left on disk without being read or rewritten.

The source/native-host checks for this boundary are recorded in `output/staged-rewrite/2026-10-23-stage4-managed-manifest/` and the staged rewrite ledger. Structural checkpoint fixtures, controlled worker acknowledgments, relocated interpreter/adapter startup and mocked browser scenarios have distinct evidence limits. They do not establish real tensor synthesis, installed-app voice/preset acceptance, fresh-host provider setup, Windows/Linux execution or whole-dictation latency. No ranked result, model/core artifact or hosted/mirror copy changed in this source slice. Those outstanding acceptance and generation-lease gates remain required.

- October 23, 2026 LFM native ownership slice: the canonical
  `lfm_audio_gguf/lfm2-5-audio-1-5b-q4-0` model uses the configured Speech store
  and connected external routing consistently for selection, generation leases,
  installation, catalog/storage and removal. Its four GGUF headers and the
  complete prepared native runner are required. ZIP presence alone means
  installed, not ready; “Active” reflects a running CLI, not a selected setting.
  Model Hub's normal Select action prepares an existing local archive in a
  cancellable background job. Fresh downloads verify their pinned manifest and
  prepare the runner in private staging before full generation activation.
  Failed activation retries retain verified downloads and discard only the
  recipe's declared derived runner output. Installed archives derive through a
  local snapshot receipt and `vox-jot-lfm-runner.json`; this records local input
  consistency and dependency files, and does not invent publisher provenance.
  Synthesis holds the actual model/executable destination lease and performs no
  runner extraction or permission changes. Native CLI completion drains bounded
  pipes concurrently and stops its owned process tree before releasing files;
  Sherpa and Qwen share that process owner. The four existing native voices are
  listed with canonical `lfm-us-female`, `lfm-us-male`, `lfm-uk-female` and
  `lfm-uk-male` IDs. The CLI still loads the model per utterance; this is not a
  new warm tensor runtime. Source, controlled CLI/PCM and mocked-browser evidence
  are separate from actual LFM model, installed-app, hardware/latency and full
  benchmark acceptance. The existing benchmark script's direct LFM route only
  reads a prepared runner; app-path verification must use `--use-app-api`.
  No hosted archive, model bytes, artifact pins or ranked result changed.

- October 23, 2026 VibeVoice ownership slice: `vibevoice/vibevoice-realtime-0-5b`
  is one canonical managed Speech model. The old native context, one-shot bridge,
  developer venv, default storage helper, raw deletion and bespoke catalog owner
  are removed. Model Hub installs checkpoint files, local Qwen tokenizer files
  and 25 immutable upstream voice presets as one digest-verified atomic generation.
  Inputs come from the existing model/tokenizer repositories and an immutable
  Microsoft Git revision; credentials remain scoped to the Hugging Face origin.
  No hosted model/core archive is rebuilt or republished in this source slice.
  The generated model contract includes the complete runtime/resource profile.
  Normal Select prepares the app-managed dependency environment and warm worker;
  installed files/selected settings alone cannot establish Ready or Active.
  Labs remains required. The pinned Torch package lacks a macOS Intel wheel, so
  this provider is blocked there rather than offering an impossible setup.
  Matching wheels on other declared platforms are not runtime acceptance proof.
  Reference: [Torch publisher files](https://pypi.org/project/torch/2.11.0/#files).
  Exact canonical preset voices, guidance and normal preview are covered by source
  and mocked-browser checks. Actual upstream preset decoding and local tokenizer
  preparation are component evidence only. Full checkpoint inference, fresh
  managed setup, installed catalog → voice → preset → decodable synthesis, full
  suite metrics and practical latency/resource acceptance remain required. Use
  `--use-app-api` for app-path benchmark evidence; the unified managed worker
  diagnostic must not be substituted for normal app acceptance or warm timings.
  No ranked row or metric changes. The external mirror and earlier OCR/Moonshine
  provenance/publication requirements remain open; record actual missing storage,
  authorization or access before requesting any blocked action.
