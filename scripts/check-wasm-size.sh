#!/usr/bin/env bash
# ===== File: scripts/check-wasm-size.sh - size budgets of the browser wasm modules =====
#
# The browser codec is generic (no typed protocol `Deserialize`); a single typed
# `from_value::<T>` on a protocol type links the visitors back and multiplies the size,
# so this budget is what catches it. The UI fragment validator is loaded beside it for
# every panel with an addon client module, so it has a budget of its own: most of it is
# the sdk-spec schema tables and the strict decoders of the payloads a module may send
# (measured at 776 KB raw / 239 KB gzipped). Raise the numbers only with a measurement.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
WWW_JS="$ROOT/tentaflow-core/www/js"
FAILED=0

# check <file> <max raw KB> <max gzipped KB>
check() {
  local file="$1" max_raw="$2" max_gzipped="$3"
  if [[ ! -f "$file" ]]; then
    echo "missing $file - build tentaflow-core first" >&2
    FAILED=1
    return
  fi
  local raw_kb gzipped_kb
  raw_kb=$(( $(wc -c < "$file") / 1024 ))
  gzipped_kb=$(( $(gzip -c "$file" | wc -c) / 1024 ))
  echo "$(basename "$file"): ${raw_kb} KB raw (budget ${max_raw}), ${gzipped_kb} KB gzipped (budget ${max_gzipped})"
  if [[ $raw_kb -gt $max_raw || $gzipped_kb -gt $max_gzipped ]]; then
    echo "$(basename "$file") over budget" >&2
    FAILED=1
  fi
}

check "$WWW_JS/protocol/wasm_glue_bg.wasm" 1536 420
check "$WWW_JS/sdk-runtime/ui_validate_glue_bg.wasm" 816 250
check "$ROOT/target-addon-client-wasm/notes.instrumented.wasm" 768 256

exit "$FAILED"
