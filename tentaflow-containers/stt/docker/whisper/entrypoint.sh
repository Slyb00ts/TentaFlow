#!/usr/bin/env bash
# =============================================================================
# File: entrypoint.sh
# Description: whisper.cpp's server, direct-http (no sidecar): the Core speaks
#              HTTP to the host-mapped port. whisper.cpp loads one GGML file.
#              TentaFlow fetches it at the deploy into the node's models root
#              (the hub cache every engine of the node shares, mounted at
#              /data/models) and names it in MODEL_PATH; the image downloads
#              nothing.
# =============================================================================

set -uo pipefail

PORT="${PORT:-8081}"
WHISPER_ARGS="${WHISPER_ARGS:---threads 4 --processors 1}"

if [[ -z "${MODEL_PATH:-}" || ! -f "$MODEL_PATH" ]]; then
  echo "[entrypoint] ERROR: MODEL_PATH names no GGML file (${MODEL_PATH:-unset}); TentaFlow fetches it at the deploy"
  exit 1
fi

echo "[entrypoint] whisper on 0.0.0.0:$PORT (model=$MODEL_PATH)"
# --inference-path: whisper.cpp serves /inference by default, and the Core
# (api=openai-compatible) posts to /v1/audio/transcriptions. The multipart
# `file` and the {"text":...} answer agree, so the path alone is changed.
# shellcheck disable=SC2086
exec whisper-server \
  --host 0.0.0.0 --port "$PORT" \
  --model "$MODEL_PATH" \
  --inference-path /v1/audio/transcriptions \
  $WHISPER_ARGS
