#!/usr/bin/env sh
# ============ File: macos-sdk.sh — Select the active macOS SDK for native host tools. ============

resolve_macos_sdk() {
  case "$1" in
    macos-*) ;;
    *) return 0 ;;
  esac
  local sdk
  sdk="$(xcrun --sdk macosx --show-sdk-path)" || return 1
  if [ ! -d "$sdk" ]; then
    echo "Nie znaleziono SDK macOS: $sdk" >&2
    return 1
  fi
  # An implicit sysroot can mix Xcode's linker with a newer CLT SDK.
  # SDKROOT reaches Cargo build scripts, CMake, and direct compiler calls.
  export SDKROOT="$sdk"
}
