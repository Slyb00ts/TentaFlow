#!/bin/bash
# =============================================================================
# File: mockups_unified/lib/view.sh
# Purpose: Builds the controls written in Rust (tentaflow-view) for the pages of
#          this catalogue: mockups_unified/view/view.js + view_bg.wasm.
# Usage:   mockups_unified/lib/view.sh        (needs the wasm-bindgen CLI)
# =============================================================================
set -e
cd "$(dirname "$0")/../.."
target=${CARGO_TARGET_DIR:-$PWD/target_shared}
cargo build --offline -j 2 -p tentaflow-view-web --target wasm32-unknown-unknown --profile release-wasm --target-dir "$target" 2>&1 | grep -vE 'semver metadata|manifest\) generated|^$'
wasm-bindgen --target web --out-dir mockups_unified/view --out-name view "$target/wasm32-unknown-unknown/release-wasm/tentaflow_view_web.wasm"
ls -l mockups_unified/view | awk '{print $5, $9}'
