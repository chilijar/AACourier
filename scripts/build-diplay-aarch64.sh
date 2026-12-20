#!/bin/bash
# 在独立构建目录应用 DiPlay 互操作补丁，不修改 vendor 源树。
set -euo pipefail
cd "$(dirname "$0")/.."
root=$PWD
build=$(mktemp -d "${TMPDIR:-/tmp}/aacourier-diplay-XXXXXX")
trap 'rm -rf -- "$build"' EXIT
cp -r crates vendor Cargo.toml Cargo.lock .cargo scripts "$build/"
patch --batch --forward -d "$build" -p1 < scripts/diplay-airplay.patch
if [[ ${1:-} == --test-link ]]; then
    # 只在临时副本引入链路层测试依赖，原工作区继续使用未打补丁的上游。
    cp scripts/airplay-zero-timer.rs "$build/crates/airplay/tests/zero_timer.rs"
    cat >>"$build/crates/airplay/Cargo.toml" <<'EOF'

[dev-dependencies.catplay_iap2_link]
path = "../../vendor/catplay/core/catplay_iap2_link"
EOF
    CARGO_TARGET_DIR="$root/target/diplay-link-test" cargo test --manifest-path "$build/Cargo.toml" -p airplay --test zero_timer
    exit 0
fi
CARGO_TARGET_DIR="$root/target/diplay" "$build/scripts/cross-aarch64.sh"
printf 'DiPlay ARM64: %s\n' "$root/target/diplay/aarch64-unknown-linux-gnu/release/aacourier"
