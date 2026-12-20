import { copyFileSync, readFileSync, writeFileSync, mkdirSync } from "node:fs";
import { fileURLToPath } from "node:url";
process.chdir(fileURLToPath(new URL("../src-tauri/", import.meta.url)));
const dir = "gen/android/app/",
  main = dir + "src/main/",
  dest = main + "java/mx/canvasinstant/app/";
const file = main + "AndroidManifest.xml";
const manifest = readFileSync(file, "utf8")
  .replace(
    'android:icon="@mipmap/ic_launcher"',
    'android:icon="@drawable/canvas_instant"',
  )
  .replace(/android:allowBackup="true"/g, 'android:allowBackup="false"');
writeFileSync(
  file,
  manifest.includes("android:allowBackup")
    ? manifest
    : manifest.replace(
        "<application",
        '<application android:allowBackup="false"',
      ),
);
mkdirSync(main + "res/drawable-nodpi", { recursive: true });
copyFileSync("icons/icon.png", main + "res/drawable-nodpi/canvas_instant.png");
mkdirSync(dest, { recursive: true });
copyFileSync(
  "android-plugin/CanvasInterceptPlugin.kt",
  dest + "CanvasInterceptPlugin.kt",
);
writeFileSync(
  dir + "canvas.pro",
  "-keep class mx.canvasinstant.app.CanvasClient { *; }\n-keep class mx.canvasinstant.app.CanvasInterceptPlugin { *; }\n-keep class mx.canvasinstant.app.VaultArgs { *; }\n",
);
