#!/bin/bash
# 在独立构建目录应用 DiPlay 互操作补丁，不修改 vendor 源树。
set -euo pipefail
scripts=$(cd "$(dirname "$0")" && pwd)
cd "$scripts/../../.."
root=$PWD
build=$(mktemp -d "${TMPDIR:-/tmp}/aacourier-diplay-XXXXXX")
trap 'rm -rf -- "$build"' EXIT
cp -r crates vendor Cargo.toml Cargo.lock .cargo "$build/"
mkdir "$build/hardware"
cp hardware/cross-aarch64.sh "$build/hardware/"
patch --batch --forward -d "$build" -p1 < "$scripts/diplay-airplay.patch"
patch --batch --forward -d "$build" -p1 < "$scripts/aac-rtp-buffer.patch"
if [[ ${1:-} == --test-audio ]]; then
    CARGO_TARGET_DIR="$root/target/diplay-link-test" cargo test --manifest-path "$build/Cargo.toml" -p airplay --test audio_replay -- --include-ignored
    exit 0
fi
if [[ ${1:-} == --native-avc || ${1:-} == --a733-native-avc ]]; then
    # 仅台架实验构建使用板端 GStreamer，普通发布版仍无此依赖。
    patch --batch --forward -d "$build" -p1 < "$scripts/av-timing.patch"
    cp "$scripts/av-timing.rs" "$build/crates/aahost/src/av_timing.rs"
    patch --batch --forward -d "$build" -p1 < "$scripts/native-avc.patch"
    if [[ ${1:-} == --a733-native-avc ]]; then
        cp "$scripts/../../radxa-cubie-a7z/scripts/native-avc.rs" "$build/crates/aacourier/src/carlink/native.rs"
    else
        cp "$scripts/native-avc.rs" "$build/crates/aacourier/src/carlink/native.rs"
    fi
fi
if [[ ${1:-} == --avc-probe || ${1:-} == --test-avc-probe ]]; then
    # 仅实验构建读取临时标记，普通构建无此路径。
    patch --batch --forward -d "$build" -p1 < "$scripts/avc-scale-probe.patch"
    cp "$scripts/avc-rect.rs" "$build/vendor/catplay/carplay/catplay_carplay/src/screen/tx/"
    if [[ $1 == --test-avc-probe ]]; then
        cp "$scripts"/avc-rect{,-test}.rs "$build/crates/airplay/tests/"
        CARGO_TARGET_DIR="$root/target/diplay-link-test" cargo test --manifest-path "$build/Cargo.toml" -p airplay --test avc-rect-test
        exit 0
    fi
fi
if [[ ${1:-} == --test-link ]]; then
    # 只在临时副本引入链路层测试依赖，原工作区继续使用未打补丁的上游。
    cp "$scripts/airplay-zero-timer.rs" "$build/crates/airplay/tests/zero_timer.rs"
    cat >>"$build/crates/airplay/Cargo.toml" <<'EOF'

[dev-dependencies.catplay_iap2_link]
path = "../../vendor/catplay/core/catplay_iap2_link"
EOF
    CARGO_TARGET_DIR="$root/target/diplay-link-test" cargo test --manifest-path "$build/Cargo.toml" -p airplay --test zero_timer
    exit 0
fi
CARGO_TARGET_DIR="$root/target/diplay" "$build/hardware/cross-aarch64.sh"
printf 'DiPlay ARM64: %s\n' "$root/target/diplay/aarch64-unknown-linux-gnu/release/aacourier"
