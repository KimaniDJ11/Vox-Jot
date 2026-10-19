# Vox Jot Speech Runtime

This is the app-managed runtime for OpenVoice, Chatterbox, Kokoro, Supertonic and XTTS. Each versioned artifact includes its own relocatable CPython and target-specific dependency wheels. Build one platform with `bash scripts/build-speech-runtime.sh --target macos-aarch64`, or use `--all`; `--output` chooses a staging directory.

Vox Jot starts `python -m runtime.app` with a private parent pipe. The first line supplies the session identity, credential and protocol version; the pipe stays open until shutdown. The runtime binds an available loopback port and announces its process identity, address, version and capabilities. Every HTTP endpoint requires both the Bearer credential and the session header. A health response or configured external endpoint cannot establish owned identity. Public Local API/MCP authentication is separate.

The authenticated operations are `/runtime/session`, `/health`, `/listen/catalog`, `/listen/voices`, `/listen/prepare`, `/listen/selection`, `/v1/audio/speech` and `/v1/audio/voice-conversion`. Documentation endpoints are disabled. Protocol and capability negotiation occurs at preparation, and synthesis carries that session across chunks. Parent exit drains the runtime and stops its owned workers.

Model weights remain in the app model store. Model-specific dependencies and workers are prepared by the app-managed host under `SPEECH_RUNTIME_STATE_DIR`; profile loading retains UUID and symlink confinement. The shared installation transaction, bounded idle/hardware leases and request-level cancellation remain tracked in the staged rewrite ledger.
