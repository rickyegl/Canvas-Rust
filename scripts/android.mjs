import { copyFileSync, readFileSync, writeFileSync, mkdirSync } from "node:fs";
import { fileURLToPath } from "node:url";
process.chdir(fileURLToPath(new URL("../src-tauri/", import.meta.url)));
const dir = "gen/android/app/",
  main = dir + "src/main/",
  dest = main + "java/mx/canvasinstant/app/";
const file = main + "AndroidManifest.xml";
const manifest = readFileSync(file, "utf8");
if (!manifest.includes("android:allowBackup"))
  writeFileSync(
    file,
    manifest.replace(
      "<application",
      '<application android:allowBackup="false"',
    ),
  );
mkdirSync(dest, { recursive: true });
copyFileSync(
  "android-plugin/CanvasInterceptPlugin.kt",
  dest + "CanvasInterceptPlugin.kt",
);
writeFileSync(
  dir + "canvas.pro",
  "-keep class mx.canvasinstant.app.CanvasClient { *; }\n-keep class mx.canvasinstant.app.CanvasInterceptPlugin { *; }\n-keep class mx.canvasinstant.app.VaultArgs { *; }\n",
);
