#!/usr/bin/env bash
# Run after assembling the arm64 debug app. Checks JNI using actual binaries.
set -euo pipefail
cd "$(dirname "$0")/.."
classes=$(find src-tauri/gen/android/app/build -path '*/mx/canvasinstant/app/CanvasClient.class' -print -quit)
test -n "$classes"
javap -p -s "$classes" | grep -A1 'nativeIntercept(' | grep -F '(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Z)[B'
javap -p -s "$classes" | grep -A1 "nativeWarmMenu(" | grep -F "(Ljava/lang/String;Ljava/lang/String;)V"
javap -p -s "$classes" | grep -A1 "nativeWarmNavigation(" | grep -F "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)V"
javap -p -s "$classes" | grep -A1 "nativePageDecision(" | grep -F "(ZZI)V"
so=$(find src-tauri/gen/android/app/src/main/jniLibs -path '*/arm64-v8a/libcanvas_instant_lib.so' -print -quit)
test -n "$so"
nm=$(find "$NDK_HOME/toolchains/llvm/prebuilt/" -name llvm-nm -print -quit)
"$nm" -D "$so" | grep ' T Java_mx_canvasinstant_app_CanvasClient_nativeIntercept$'
"$nm" -D "$so" | grep " T Java_mx_canvasinstant_app_CanvasClient_nativeWarmMenu$"
"$nm" -D "$so" | grep " T Java_mx_canvasinstant_app_CanvasClient_nativeWarmNavigation$"
"$nm" -D "$so" | grep " T Java_mx_canvasinstant_app_CanvasClient_nativePageDecision$"
readelf=$(find "$NDK_HOME/toolchains/llvm/prebuilt/" -name llvm-readelf -print -quit)
"$readelf" -l "$so" | awk '$1=="LOAD" {found++; if ($NF !~ /^(0x4000|0x8000|0x10000)$/) bad=1} END {exit (!found || bad)}'
echo "JNI and 16 KiB segment alignment verified"
