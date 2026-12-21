"""Regression check for a standalone Tauri 2.13 Android package, no device required."""
from pathlib import Path
import sys
from zipfile import ZipFile

if len(sys.argv) != 2:
    raise SystemExit("Usage: python tests/standalone_apk.py path/to/app.apk")

with ZipFile(Path(sys.argv[1])) as package:
    native = package.read("lib/arm64-v8a/libcanvas_instant_lib.so")
    # This code path only compiles under cfg(all(dev, mobile)). The presence
    # of embedded assets alone cannot establish that the app serves them.
    if b"proxy_dev_request" in native or b"Failed to request " in native:
        raise SystemExit("FAIL: mobile development proxy present in a standalone APK")
    for name in (b"index.html", b"accounts.js", b"accounts.css"):
        if name not in native:
            raise SystemExit(f"FAIL: missing account page asset {name.decode()}")
    for method in (b"nativeModulePage", b"nativePrepareReadings", b"nativeReadingTarget"):
        if b"Java_mx_canvasinstant_app_CanvasClient_" + method + b"\x00" not in native:
            raise SystemExit(f"FAIL: missing Android module navigation export {method.decode()}")
    print("PASS: bundled account asset paths present, no Tauri mobile dev proxy")
