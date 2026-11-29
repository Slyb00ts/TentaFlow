#!/usr/bin/env bash
# =============================================================================
# File: entrypoint.sh
# Ollama, direct-http (no sidecar): the Core talks HTTP to the host-mapped
# port. Ollama's models come from Ollama's registry, not from Hugging Face, so
# they cannot lie in the hub cache; they lie in Ollama's own store under the
# node's models root (/data/models/ollama), where a recreated container finds
# them again. The model the tile names (MODEL) is pulled before the server
# answers on its port, so a tile that is ready has its model.
# =============================================================================

set -uo pipefail

export OLLAMA_MODELS="${OLLAMA_MODELS:-/data/models/ollama}"
mkdir -p "$OLLAMA_MODELS"

# The wizard's editable command (Override): run verbatim, over the same store.
if [ -n "${ENGINE_LAUNCH_CMD:-}" ]; then
  echo "[entrypoint] ENGINE_LAUNCH_CMD override"
  exec sh -c "$ENGINE_LAUNCH_CMD"
fi

OLLAMA_PORT="${PORT:-${OLLAMA_PORT:-11434}}"

# MODEL is the tile's model; MODEL_PULL adds more ("llama3:8b,qwen2.5:7b").
WANTED=()
[ -n "${MODEL:-}" ] && WANTED+=("$MODEL")
if [ -n "${MODEL_PULL:-}" ]; then
  IFS=',' read -ra MORE <<<"$MODEL_PULL"
  for model in "${MORE[@]}"; do
    model="${model//[[:space:]]/}"
    [ -n "$model" ] && WANTED+=("$model")
  done
fi

# `ollama pull` redraws a terminal: one line a layer and a percent is kept,
# and whatever else it says (its last word, an error).
pull_progress() {
  sed -u -e 's/\x1b\[[0-9;?]*[A-Za-z]//g' | awk '
    match($0, /pulling [0-9a-f]+: +[0-9]+%/) {
      now = substr($0, RSTART, RLENGTH)
      layer = now
      sub(/:.*/, "", layer)
      if (said[layer] != now) { print "[ollama-pull] " now; fflush() }
      said[layer] = now
      next
    }
    /^pulling manifest/ || /^[[:space:]]*$/ { next }
    { print "[ollama-pull] " $0; fflush() }'
}

if [ "${#WANTED[@]}" -gt 0 ]; then
  # Ollama pulls through its server: one on a port nobody is told, stopped
  # before the real one starts.
  export OLLAMA_HOST="127.0.0.1:11999"
  ollama serve >/tmp/ollama-pull.log 2>&1 &
  PULLER=$!
  for _ in $(seq 1 60); do
    ollama list >/dev/null 2>&1 && break
    kill -0 "$PULLER" 2>/dev/null || break
    sleep 1
  done
  for model in "${WANTED[@]}"; do
    if ollama show "$model" >/dev/null 2>&1; then
      echo "[entrypoint] $model is in $OLLAMA_MODELS"
      continue
    fi
    echo "[entrypoint] ollama pull $model -> $OLLAMA_MODELS"
    if ! ollama pull "$model" 2>&1 | tr '\r' '\n' | pull_progress; then
      echo "[entrypoint] ERROR: pull of $model failed"
      tail -n 20 /tmp/ollama-pull.log
      exit 1
    fi
    if ! ollama show "$model" >/dev/null 2>&1; then
      echo "[entrypoint] ERROR: $model is not in the store after its pull"
      tail -n 20 /tmp/ollama-pull.log
      exit 1
    fi
  done
  kill "$PULLER" 2>/dev/null
  wait "$PULLER" 2>/dev/null
fi

# Ollama has no --host/--port flags; OLLAMA_HOST sets the bind.
export OLLAMA_HOST="0.0.0.0:${OLLAMA_PORT}"
echo "[entrypoint] ollama on ${OLLAMA_HOST} (models: ${OLLAMA_MODELS})"
exec ollama serve
