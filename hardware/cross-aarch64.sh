#!/bin/bash
# 交叉编译 aarch64 板（Radxa Zero 3W 等 arm64 的 Debian / Armbian）上运行的守护进程。
#
# 用法：hardware/cross-aarch64.sh            构建 target/aarch64-unknown-linux-gnu/release/aacourier
#       hardware/cross-aarch64.sh --test     构建后再把全仓测试编译成 aarch64，经运行器执行
#
# 需要：
#   - rustup 目标 aarch64-unknown-linux-gnu（中国网络下安装时设
#     RUSTUP_DIST_SERVER=https://rsproxy.cn）；
#   - PROTOC（默认 ~/.local/bin/protoc）；
#   - aarch64 的 C / C++ 交叉编译器和链接器。已经设置了下面这些环境变量时照用：
#     CC_aarch64_unknown_linux_gnu、CXX_aarch64_unknown_linux_gnu、
#     AR_aarch64_unknown_linux_gnu、CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER；
#     没有设置时用本机的 zig 包装脚本 ~/.local/bin/aarch64-zcc、aarch64-zcxx、
#     aarch64-zld、aarch64-zar、aarch64-zranlib（安装方式见 AGENTS.local.md）。
#
# --test 需要一个能在本机运行 aarch64 可执行文件的运行器，默认
# ~/.local/bin/aarch64-qemu（qemu 用户态模拟），可用 AARCH64_RUNNER 指定。
set -euo pipefail
cd "$(dirname "$0")/.."

TARGET=aarch64-unknown-linux-gnu
export PROTOC="${PROTOC:-$HOME/.local/bin/protoc}"

if [ -z "${CC_aarch64_unknown_linux_gnu:-}" ] && [ -x "$HOME/.local/bin/aarch64-zcc" ]; then
    export CC_aarch64_unknown_linux_gnu="$HOME/.local/bin/aarch64-zcc"
    export CXX_aarch64_unknown_linux_gnu="$HOME/.local/bin/aarch64-zcxx"
    export AR_aarch64_unknown_linux_gnu="$HOME/.local/bin/aarch64-zar"
    export RANLIB_aarch64_unknown_linux_gnu="$HOME/.local/bin/aarch64-zranlib"
    export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER="$HOME/.local/bin/aarch64-zld"
fi
if [ -z "${CC_aarch64_unknown_linux_gnu:-}" ] || [ -z "${CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER:-}" ]; then
    echo "缺少 aarch64 交叉 C 工具链：请设置 CC_aarch64_unknown_linux_gnu 与 CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER，" >&2
    echo "或安装 ~/.local/bin/aarch64-z* 包装脚本（见 AGENTS.local.md）" >&2
    exit 1
fi

# vendor/catplay 的 catplay_hap 在 Linux/aarch64 下要编译一段汇编，其中用到的
# AARCH64_SIGN_LINK_REGISTER / AARCH64_VALIDATE_LINK_REGISTER 两个宏，在它的构建脚本
# 生成的头文件里没有定义（上游没有跑过这个目标的构建）。这里经编译参数补上空
# 定义，与 BoringSSL 在不带指针认证和分支保护时的定义一致。vendor 保持原样。
export CFLAGS_aarch64_unknown_linux_gnu="${CFLAGS_aarch64_unknown_linux_gnu:-} -DAARCH64_SIGN_LINK_REGISTER= -DAARCH64_VALIDATE_LINK_REGISTER="

cargo build --release --target "$TARGET" -p aacourier -p aahost -p iap2 --bin aacourier --bin aac-wpp --bin aac-iap2

BIN="${CARGO_TARGET_DIR:-target}/$TARGET/release/aacourier"
echo "已构建 $BIN（$(stat -c %s "$BIN") 字节）"
if command -v readelf >/dev/null; then
    echo "运行所需的 glibc 版本：$(readelf -V "$BIN" | grep -o 'GLIBC_[0-9.]*' | sort -uV | tail -1)"
    echo "依赖的共享库："
    readelf -d "$BIN" | grep -o 'Shared library: \[.*\]' | sed 's/Shared library: //' | tr '\n' ' '
    echo
fi

if [ "${1:-}" != "--test" ]; then
    exit 0
fi

RUNNER="${AARCH64_RUNNER:-$HOME/.local/bin/aarch64-qemu}"
if [ ! -x "$RUNNER" ]; then
    echo "没有可用的 aarch64 运行器（$RUNNER）：测试只编译，不运行" >&2
    exit 0
fi
shift
cargo test --workspace --target "$TARGET" --config "target.$TARGET.runner=[\"$RUNNER\"]" "$@"
