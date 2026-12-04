#!/bin/bash
# AACourier APK 一键构建（本机形态——环境路径与坑见 AGENTS.local.md）
#
# 产出：android/app/build/outputs/apk/debug/app-debug.apk
# 前置（一次性，见 AGENTS.local.md）：
#   - JDK17 ~/tmp/jdk17 / NDK r27c ~/android-sdk/ndk-27（符号链接已修）
#   - rustup target aarch64-linux-android（须 rsproxy 镜像）
#   - cargo-ndk / 预建 android libopus（~/tmp/opus-android，cmake+NDK 工具链）
set -e
cd "$(dirname "$0")/.."

source ~/.cargo/env
NDK=$HOME/android-sdk/ndk-27
SYSROOT=$NDK/toolchains/llvm/prebuilt/linux-x86_64/sysroot
export PROTOC=$HOME/.local/bin/protoc
export ANDROID_NDK_HOME=$NDK
export JAVA_HOME=$HOME/tmp/jdk17
export PATH=$JAVA_HOME/bin:$PATH
# 预建 libopus（opus2 被 catplay_audio 以 dynamic feature 依赖——android
# 无系统 opus，须 OPUS_LIB_DIR 指向自建静态库）
export OPUS_LIB_DIR=$HOME/tmp/opus-android
# fdk-aac-sys 的 FDK 源在 __ANDROID__ 下引 AOSP 平台私有头 log/log.h
# （NDK 不可见）——android/shim/log/log.h 垫片转发 android/log.h；
# cc-rs 需显式 sysroot（注意 env 名下划线形态，bash 不接受横线标识符）
SHIM=$PWD/android/shim
export "CFLAGS_aarch64_linux_android=--sysroot=$SYSROOT -I$SHIM"
export "CXXFLAGS_aarch64_linux_android=--sysroot=$SYSROOT -I$SHIM"

echo "── ① 交叉编译 libcourier.so（aarch64）…"
cargo ndk -t arm64-v8a -P 26 -o android/app/src/main/jniLibs build --release -p courier-android
ls -la android/app/src/main/jniLibs/arm64-v8a/

echo "── ② Gradle 打包 APK…"
cd android
./gradlew assembleDebug --no-daemon

echo "── ③ 产物："
ls -la app/build/outputs/apk/debug/app-debug.apk
echo "安装：adb install -r app/build/outputs/apk/debug/app-debug.apk"
