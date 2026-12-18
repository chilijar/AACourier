#!/bin/bash
# 在独立构建目录应用 DiPlay 互操作补丁，不修改 vendor 源树。
set -euo pipefail
cd "$(dirname "$0")/.."
root=$PWD
build=$(mktemp -d "${TMPDIR:-/tmp}/aacourier-diplay-XXXXXX")
trap 'rm -rf -- "$build"' EXIT
cp -r crates vendor Cargo.toml Cargo.lock .cargo scripts "$build/"
patch --batch --forward -d "$build" -p1 < scripts/diplay-airplay.patch
CARGO_TARGET_DIR="$root/target/diplay" "$build/scripts/cross-aarch64.sh"
printf 'DiPlay ARM64: %s\n' "$root/target/diplay/aarch64-unknown-linux-gnu/release/aacourier"
