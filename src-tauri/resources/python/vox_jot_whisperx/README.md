# Owned WhisperX adapter

`whisper-diarization` uses one authenticated owned PCM worker and one warm
local CTranslate2 model. Its versioned environment is prepared through Model
Hub using the verified managed Python core, not a developer environment.
The descriptor requires the full checkpoint, tokenizer, vocabulary,
preprocessor and its local Pyannote 3.1 speaker components. Model Hub uses
the existing Hugging Face token flow for those gated components and prepares
both ASR and speaker environments. Setup verifies bundled VAD and mel-filter
digests before activation.

WhisperX ASR batch size, automatic language detection, CPU int8/CUDA float16,
Pyannote VAD thresholds, chunking and segment timestamps remain unchanged.
The owned VAD constructs Pyannote's native 4 API with the original raw-score
algorithm. No installed library source is patched. Inference is local-only,
with no implicit diarizer or Hugging Face token. The selected speaker model
executes separately through the native analysis policy. Selecting WhisperX in
the Speaker Isolation group composes its local Pyannote 3.1 components using
the existing owned speaker worker and reports canonical WhisperX provenance; `no_speaker_labels`
does no speaker inference. Forced word alignment was not part of this ASR
path and is not added here. Reader's optional aligner is a separate consumer.

The common worker provides one model, 30-second idle cache, bounded PCM,
claims, cancellation/reaping and authenticated execution-device negotiation.
Actual CTranslate2 execution is CPU or CUDA; it never advertises Metal.
Source/native diagnostics are separate from installed-app, full-corpus,
cross-platform and concurrent recording/memory acceptance.

## Upstream algorithm provenance

The ASR, raw VAD scores, binarization/min-cut, chunk merging, log-mel math and
related types are the pinned WhisperX 3.4.2 subset from
https://github.com/m-bain/whisperX/tree/v3.4.2/whisperx under BSD-2-Clause.
Copyright (c) 2024 Max Bain; retained license: `LICENSE.whisperx`.
The source is owned/bundled here, with package-relative imports, local PCM-only
input and prepared-VAD construction. Unused Silero selection, decoder/PATH
helpers, word alignment, implicit diarization, unused VAD utilities and types
are excluded. Their NLTK dependency is not installed in this runtime.
The 17,719,103-byte VAD and 4,271-byte mel filter are the unmodified pinned
wheel assets; the protocol records their digests. Transcription options and
used ASR/VAD/math bodies are preserved, rather than rewritten in site-packages.
