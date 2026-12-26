#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ARTIFACT_DIR="${SPEECH_RUNTIME_ARTIFACT_DIR:-$ROOT_DIR/dist}"
HF_REPO="${HF_SPEECH_RUNTIME_REPO:-IrieDinamik/vox-jot-models}"
PYTHON_BIN="${SPEECH_RUNTIME_PYTHON:-python3.11}"

if ! command -v hf >/dev/null 2>&1; then
  echo "Missing Hugging Face CLI; install hf and authenticate first." >&2
  exit 1
fi
if ! hf auth whoami >/dev/null 2>&1; then
  echo "Hugging Face CLI is not authenticated. Run: hf auth login" >&2
  exit 1
fi
"$PYTHON_BIN" "$ROOT_DIR/scripts/verify-speech-runtime-artifacts.py" "$ARTIFACT_DIR" --require-signed --require-all
VERSION="$("$PYTHON_BIN" - "$ROOT_DIR/speech-runtime/protocol.json" <<'PY_VERSION'
import json, sys
print(json.load(open(sys.argv[1]))["adapter_version"])
PY_VERSION
)"
PUBLISH_DIR="$(mktemp -d)"
VERIFY_DIR="$(mktemp -d)"
trap 'rm -rf "$PUBLISH_DIR" "$VERIFY_DIR"' EXIT
cp "$ARTIFACT_DIR"/speech-runtime-"$VERSION"-*.tar.gz "$PUBLISH_DIR/"
cp "$ARTIFACT_DIR"/speech-runtime-"$VERSION"-*.tar.gz.sha256 "$PUBLISH_DIR/"
cp "$ARTIFACT_DIR/speech-runtime-index.json" "$PUBLISH_DIR/speech-runtime-$VERSION-index.json"
hf upload "$HF_REPO" "$PUBLISH_DIR" tts/releases \
  --commit-message "Publish owned Speech runtime $VERSION with checksums and protocol manifest"
for artifact in "$PUBLISH_DIR"/*; do
  name="$(basename "$artifact")"
  hf download "$HF_REPO" "tts/releases/$name" --local-dir "$VERIFY_DIR" --quiet
  cmp "$artifact" "$VERIFY_DIR/tts/releases/$name"
done
echo "Published and byte-verified Speech runtime $VERSION on $HF_REPO."
