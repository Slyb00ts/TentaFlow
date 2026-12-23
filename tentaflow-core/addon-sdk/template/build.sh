#!/bin/bash
# Builds the add-on and packs it into <name>.zip for "Zainstaluj z ZIP".
set -euo pipefail
cd "$(dirname "$0")"
name=$(sed -n 's/^name = "\(.*\)"/\1/p' Cargo.toml | head -1)
cargo build --release --target wasm32-wasip1
cp "${CARGO_TARGET_DIR:-target}/wasm32-wasip1/release/${name//-/_}.wasm" addon.wasm
rm -f "$name.zip"
zip -q "$name.zip" manifest.toml blocks.json DESCRIPTION.md addon.wasm
echo "$PWD/$name.zip"
