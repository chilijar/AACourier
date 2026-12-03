#!/usr/bin/env bash
# wifi-probe 构建：纯 SDK 工具链（javac → d8 → aapt2 → zip → apksigner），无 Gradle 依赖。
# 前置：JDK17（~/tmp/jdk17）+ Android SDK（~/android-sdk）。
set -euo pipefail
cd "$(dirname "$0")"

SDK="${ANDROID_HOME:-$HOME/android-sdk}"
JAVA_HOME="${JAVA_HOME:-$HOME/tmp/jdk17}"
BT="$SDK/build-tools/35.0.0"
PLAT="$SDK/platforms/android-35/android.jar"
export PATH="$JAVA_HOME/bin:$PATH"

PKG=dev.aacourier.wifiprobe
PKGDIR=dev/aacourier/wifiprobe
rm -rf build && mkdir -p build/obj build/dex

echo "[1/5] javac"
javac -source 17 -target 17 -encoding UTF-8 \
    -classpath "$PLAT" -d build/obj \
    src/$PKGDIR/*.java

echo "[2/5] d8"
"$BT/d8" --release --lib "$PLAT" --min-api 29 \
    --output build/dex build/obj/$PKGDIR/*.class

echo "[3/5] aapt2 link"
"$BT/aapt2" link -I "$PLAT" \
    --manifest AndroidManifest.xml \
    --min-sdk-version 29 --target-sdk-version 34 \
    --version-code 1 --version-name 0.1 \
    -o build/app.unsigned.apk

echo "[4/5] 打入 classes.dex"
(cd build/dex && zip -qX ../app.unsigned.apk classes.dex)

echo "[5/5] 签名"
if [ ! -f build/debug.keystore ]; then
    keytool -genkeypair -keystore build/debug.keystore -storepass android \
        -keypass android -alias androiddebugkey -keyalg RSA -keysize 2048 \
        -validity 10000 -dname "CN=Android Debug,O=Android,C=US" >/dev/null 2>&1
fi
"$BT/zipalign" -f 4 build/app.unsigned.apk build/wifi-probe.apk
"$BT/apksigner" sign --ks build/debug.keystore --ks-pass pass:android \
    --key-pass pass:android build/wifi-probe.apk

echo "OK: $(pwd)/build/wifi-probe.apk"
