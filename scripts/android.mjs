import { copyFileSync, readFileSync, writeFileSync, mkdirSync, rmSync } from "node:fs";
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

// Optional parallel install for debug builds signed with a different key.
// Keep the namespace intact for JNI. Release builds retain their original ID.
const buildFile = dir + "build.gradle.kts";
const previewFile = dir + "src/debug/res/values/canvas_preview.xml";
const debugBlock = 'getByName("debug") {';
const suffix = '\n            applicationIdSuffix = ".preview"';
const build = readFileSync(buildFile, "utf8").replace(debugBlock + suffix, debugBlock).replace(debugBlock + suffix.replace(".preview", ".archive"),debugBlock);
const archive = process.argv.includes("--archive");
if (archive || process.argv.includes("--preview")) {
  if (!build.includes(debugBlock)) throw new Error("Android debug build type missing");
  mkdirSync(dir + "src/debug/res/values", { recursive: true });
  writeFileSync(previewFile, `<resources>
    <string name="app_name">Canvas Instant ${archive ? "Archive" : "Preview"}</string>
    <string name="main_activity_title">Canvas Instant ${archive ? "Archive" : "Preview"}</string>
</resources>\n`);
  writeFileSync(buildFile, build.replace(debugBlock, debugBlock + (archive ? suffix.replace(".preview", ".archive") : suffix)));
} else {
  rmSync(previewFile, { force: true });
  writeFileSync(buildFile, build);
}

// A temporary signing key cannot update another build. Keep the package
// namespace for JNI, but avoid collisions with existing installs and data.
const testBuild = process.env.CANVAS_TEST_BUILD;
const testStrings = dir + "src/release/res/values/canvas_test.xml";
const releaseBlock = 'getByName("release") {';
let release = readFileSync(buildFile, "utf8").replace(
  /\n            applicationIdSuffix = "\.testbuild[0-9]+"/g, "",
);
if (testBuild) {
  if (!/^\d{1,12}$/.test(testBuild) || !release.includes(releaseBlock))
    throw new Error("Invalid test build or Android release configuration");
  release = release.replace(releaseBlock, releaseBlock +
    '\n            applicationIdSuffix = ".testbuild' + testBuild + '"');
  mkdirSync(dir + "src/release/res/values", { recursive: true });
  writeFileSync(testStrings, `<resources>
    <string name="app_name">Canvas Instant Test ${testBuild}</string>
    <string name="main_activity_title">Canvas Instant Test ${testBuild}</string>
</resources>\n`);
} else {
  rmSync(testStrings, { force: true });
}
writeFileSync(buildFile, release);
