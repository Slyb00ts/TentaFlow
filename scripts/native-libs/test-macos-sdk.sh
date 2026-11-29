#!/usr/bin/env bash
# ============ File: test-macos-sdk.sh — Verify SDK selection with real C/C++ compile and link steps. ============
set -euo pipefail

source "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/common.sh"

if [ "$(uname -s)" != Darwin ]; then
  echo "SKIP: macOS SDK integration test requires macOS"
  exit 0
fi
require_cmd cmake xcrun

WORK="$(mktemp -d)"
WORK="$(cd "$WORK" && pwd -P)"
trap 'rm -rf "$WORK"' EXIT

# Non-macOS targets must retain their own SDK selection.
export SDKROOT="$WORK/other-sdk"
for platform in ios-arm64 ios-sim-arm64 android-arm64 linux-aarch64 windows-x86_64; do
  resolve_macos_sdk "$platform"
  [ "$SDKROOT" = "$WORK/other-sdk" ]
done
unset SDKROOT

resolve_macos_sdk "$(detect_platform)"
[ "$SDKROOT" = "$(xcrun --sdk macosx --show-sdk-path)" ]

cat > "$WORK/CMakeLists.txt" <<'CMAKE'
cmake_minimum_required(VERSION 3.20)
project(sdk_probe LANGUAGES C CXX)
if(NOT CMAKE_OSX_SYSROOT STREQUAL "$ENV{SDKROOT}")
  message(FATAL_ERROR "CMake did not select the active macOS SDK")
endif()
add_executable(probe_c probe.c)
add_executable(probe_cxx probe.cpp)
CMAKE
cat > "$WORK/probe.c" <<'C'
#include <stdio.h>
int main(void) { return puts("C SDK link OK") < 0; }
C
cat > "$WORK/probe.cpp" <<'CXX'
#include <iostream>
int main() { std::cout << "C++ SDK link OK\n"; }
CXX

cmake -S "$WORK" -B "$WORK/build"
cmake --build "$WORK/build"
"$WORK/build/probe_c"
"$WORK/build/probe_cxx"
# whisper also links its shared library outside CMake.
/usr/bin/c++ -dynamiclib "$WORK/probe.cpp" -o "$WORK/libprobe.dylib"
echo "PASS: CMake C/C++ compilation, direct dylib link, and non-macOS SDK isolation"

source "$ROOT/scripts/setup.sh"
DISTRO=macos
profile_home="$WORK/profile home"
mkdir -p "$profile_home"
printf '# Existing shell settings\n' > "$profile_home/.zshrc"
(
  unset ZDOTDIR
  install_macos_sdk_environment "$profile_home"
  install_macos_sdk_environment "$profile_home"
)
for profile in .profile .bashrc .zprofile .zshrc; do
  [ "$(grep -Fxc '. "$HOME/.config/tentaflow/macos-sdk.sh"' "$profile_home/$profile")" -eq 1 ]
done
grep -Fxq '# Existing shell settings' "$profile_home/.zshrc"
env_file="$profile_home/.config/tentaflow/macos-sdk.sh"
if grep -Fq "$SDKROOT" "$env_file"; then
  echo "The installed environment must not pin a machine-specific SDK path" >&2
  exit 1
fi
for shell in /bin/bash /bin/zsh; do
  actual=$(SDKROOT=/invalid "$shell" -c '. "$1"; printf "%s\n" "$SDKROOT"' shell "$env_file")
  [ "$actual" = "$SDKROOT" ]
done
(
  DISTRO=linux
  install_macos_sdk_environment "$WORK/non-macos-profile"
  [ ! -e "$WORK/non-macos-profile" ]
)
if DEVELOPER_DIR="$WORK/missing-xcode" install_macos_sdk_environment "$WORK/invalid-profile"; then
  echo "An invalid developer directory must fail before changing shell profiles" >&2
  exit 1
fi
[ ! -e "$WORK/invalid-profile" ]

cat > "$WORK/Cargo.toml" <<'TOML'
[package]
name = "macos-sdk-probe"
version = "0.1.0"
edition = "2021"
TOML
mkdir "$WORK/src"
printf 'pub const SDK_PROBE: bool = true;\n' > "$WORK/src/lib.rs"
cat > "$WORK/build.rs" <<'RUST'
use std::{env, process::Command};
fn main() {
    println!("cargo:rerun-if-env-changed=SDKROOT");
    let source = env::var("CARGO_MANIFEST_DIR").unwrap();
    let output = env::var("OUT_DIR").unwrap();
    assert!(Command::new("cmake").args(["-S", &source, "-B", &output])
        .status().unwrap().success());
    assert!(Command::new("cmake").args(["--build", &output])
        .status().unwrap().success());
}
RUST
SDKROOT=/invalid /bin/zsh -c '
  . "$1"
  cargo build --offline --manifest-path "$2/Cargo.toml" --target-dir "$2/cargo-target"
' shell "$env_file" "$WORK"
SDKROOT=/invalid bash "$ROOT/scripts/build.sh" build --offline \
  --manifest-path "$WORK/Cargo.toml" --target-dir "$WORK/wrapper-target"
echo "PASS: repeatable shell setup, Bash/Zsh loading, plain Cargo and Cargo wrapper native builds"
