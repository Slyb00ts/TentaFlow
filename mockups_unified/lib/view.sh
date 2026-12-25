#!/bin/bash
# =============================================================================
# File: mockups_unified/lib/view.sh
# Purpose: Builds what is written in Rust (tentaflow-view, tentaflow-console) for
#          the pages of this catalogue: the controls for rust.html and the
#          program for program.html, both in mockups_unified/view/view.js.
# Usage:   mockups_unified/lib/view.sh        (needs the wasm-bindgen CLI)
# =============================================================================
set -e
cd "$(dirname "$0")/../.."
target=${CARGO_TARGET_DIR:-$PWD/target_shared}
cargo build --offline -j 2 -p tentaflow-console-web --features gallery --target wasm32-unknown-unknown --profile release-wasm --target-dir "$target" 2>&1 | grep -vE 'semver metadata|manifest\) generated|^$'
wasm-bindgen --target web --out-dir mockups_unified/view --out-name view "$target/wasm32-unknown-unknown/release-wasm/tentaflow_console_web.wasm"
# The files the program reads while it goes lie beside its script.
cp tentaflow-console-web/src/ear.js tentaflow-view/data/portrait.mesh mockups_unified/view/
ls -l mockups_unified/view | awk '{print $5, $9}'
