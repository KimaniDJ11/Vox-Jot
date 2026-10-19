#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PYTHON_BIN="${SPEECH_RUNTIME_PYTHON:-python3.11}"
if ! command -v "$PYTHON_BIN" >/dev/null 2>&1; then
  echo "Missing build host Python: $PYTHON_BIN" >&2
  exit 1
fi
exec "$PYTHON_BIN" "$ROOT_DIR/scripts/build-speech-runtime.py" "$@"
